//! Data-driven quest walkthroughs: native list entry, acceptance, objectives,
//! turn-in, rewards and replay, without levelling a character in-game.
use super::*;
use tokio::io::AsyncReadExt;

const ACCEPT: i32 = 2147483001;
const TURN_IN: i32 = 2147483002;

struct Harness {
    lobby: Lobby,
    s: Session,
    socket: TcpStream,
    peer: SocketAddr,
    all: Vec<Helper>,
    /// The real save the tables were copied from (read-only).
    source: Connection,
    /// Bytes the server sent to this client, for refusal-message checks.
    received: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    /// When false, `seed` refuses items: every input must be bought or looted.
    seeding: bool,
    weight_limit: u16,
}

/// Missing inputs fail the run when `REKO_GAME_DIR` names the data on
/// purpose; otherwise the test reports an explicit skip instead of passing.
fn unavailable<T>(reason: &str) -> Option<T> {
    assert!(
        std::env::var_os("REKO_GAME_DIR").is_none(),
        "quest walkthrough inputs missing: {reason}"
    );
    eprintln!("SKIPPED quest walkthrough: {reason}");
    None
}

/// Copies the imported 1453 quest tables, NPC population and town starts.
async fn harness() -> Option<Harness> {
    let path = std::path::Path::new("../../reko.db");
    if !path.exists() {
        return unavailable("../../reko.db is absent");
    }
    let Some((mut lobby, s)) = crate::world_service_tests::setup() else {
        return unavailable("original game data or logs/reference-coefficients.csv is absent");
    };
    let source =
        Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    {
        let db = lobby.db.lock().unwrap();
        let mut q = source.prepare("SELECT * FROM world_town_starts").unwrap();
        let columns = q.column_count();
        let mut rows = q.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let values: Vec<rusqlite::types::Value> =
                (0..columns).map(|i| row.get(i).unwrap()).collect();
            let marks = vec!["?"; columns].join(",");
            db.execute(
                &format!("INSERT OR REPLACE INTO world_town_starts VALUES ({marks})"),
                rusqlite::params_from_iter(values),
            )
            .unwrap();
        }
    }
    {
        let db = lobby.db.lock().unwrap();
        let mut q = source
            .prepare("SELECT table_name,rule_id,data FROM world_reference_rules WHERE table_name IN ('QUEST_HELPER','QUEST_MONSTER','ITEM_EXCHANGE','SHOP_EXCLUDED_FAMILY','SHOP_EXCLUDED_ITEM','SHOP_MAX_GRADE')")
            .unwrap();
        for row in q
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, u32>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .unwrap()
        {
            let (t, id, data) = row.unwrap();
            db.execute(
                "INSERT INTO world_reference_rules VALUES(?1,?2,?3)",
                params![t, id, data],
            )
            .unwrap();
        }
    }
    lobby.merchants = crate::shops::load_population(&source, &reko_common::game_dir()).unwrap();
    let all = helpers(&lobby.db.lock().unwrap()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (socket, peer) = listener.accept().await.unwrap();
    // Drain native replies so long walkthroughs never block on socket buffers.
    let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = received.clone();
    tokio::spawn(async move {
        let mut buffer = [0u8; 8192];
        while let Ok(n) = client.read(&mut buffer).await {
            if n == 0 {
                break;
            }
            let mut sink = sink.lock().unwrap();
            // Keep only recent replies; checks look at the latest refusal.
            if sink.len() > 1 << 20 {
                sink.clear();
            }
            sink.extend_from_slice(&buffer[..n]);
        }
    });
    Some(Harness {
        lobby,
        s,
        socket,
        peer,
        all,
        source,
        received,
        seeding: true,
        weight_limit: u16::MAX,
    })
}

/// Exchange kind, inputs and rewards as (item, count) pairs.
type ExchangeRow = (i64, Vec<(u32, u32)>, Vec<(u32, u32)>);
fn exchange_row(db: &Connection, id: u32) -> ExchangeRow {
    let row = exchange_rule(db, id).unwrap();
    let pairs = |item: &str, count: &str, n: usize| {
        (1..=n)
            .map(|i| {
                (
                    number(&row, &format!("{item}{i}")) as u32,
                    number(&row, &format!("{count}{i}")) as u32,
                )
            })
            .filter(|(id, count)| *id != 0 && *count != 0)
            .collect::<Vec<_>>()
    };
    (
        number(&row, "bRandomFlag"),
        pairs("nOriginItemNum", "nOriginItemCount", 11),
        pairs("nExchangeItemNum", "nExchangeItemCount", 5),
    )
}

impl Harness {
    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.lobby.db.lock().unwrap()
    }

    /// A fresh character of the given full class code and level.
    fn prepare(&mut self, class: u16, level: u8) {
        let nation = class / 100;
        self.s.character.class = class;
        self.s.character.race = if nation == 1 { 2 } else { 12 };
        self.s.progress.level = level;
        self.s.progress.points = [0; 9];
        self.s.progress.points[0] = 40;
        self.s.rewards = crate::quest_rewards::Totals {
            loyalty: 300,
            ..Default::default()
        };
        self.s.inventory = [starter::Item::default(); 28];
        self.s.coins = 0;
        self.s.npc_dialog = None;
        self.s.skills.hp = self.s.skills.max_hp.max(1);
        let db = self.lobby.db.lock().unwrap();
        db.execute_batch(
            "DELETE FROM character_quests; DELETE FROM character_quest_kills;
             DELETE FROM character_inventory; DELETE FROM character_quest_rewards;
             UPDATE character_wallets SET coins=0;",
        )
        .unwrap();
        db.execute(
            "UPDATE lobby_characters SET class=?1,race=?2 WHERE account='test' AND slot=0",
            params![class, self.s.character.race],
        )
        .unwrap();
        crate::progress::save(&db, "test", 0, &self.s.progress).unwrap();
    }

    fn wallet(&self) -> ([starter::Item; 28], u32, crate::quest_rewards::Totals) {
        let bag = starter::inventory(&self.db(), "test", 0).unwrap();
        (bag, self.count(900000000), self.s.rewards)
    }

    fn state(&self, flag: u16) -> u8 {
        self.db()
            .query_row(
                "SELECT COALESCE((SELECT state FROM character_quests WHERE account='test' AND slot=0 AND quest=?1),0)",
                [flag],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn count(&self, item: u32) -> u32 {
        if item == 900000000 {
            return starter::coins(&self.db(), "test", 0).unwrap();
        }
        starter::inventory(&self.db(), "test", 0)
            .unwrap()
            .iter()
            .filter(|i| i.id == item)
            .map(|i| u32::from(i.count))
            .sum()
    }

    /// Places drop items (and Noah) directly; quest products are earned instead.
    fn seed(&mut self, item: u32, count: u32) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.seeding || item == 900000000,
            "item {item} must be bought or looted"
        );
        let db = self.lobby.db.lock().unwrap();
        if item == 900000000 {
            db.execute(
                "UPDATE character_wallets SET coins=coins+?1 WHERE account='test' AND slot=0",
                [count],
            )?;
            self.s.coins = starter::coins(&db, "test", 0)?;
            return Ok(());
        }
        let c = self.lobby.combat.as_ref().unwrap();
        let mut bag = Changes {
            travel: None,
            rewards: crate::quest_rewards::State::new(&db, "test", &self.s)?,
            level_state: None,
            class: None,
            bag: starter::inventory(&db, "test", 0)?,
            coins: 0,
            quests: HashMap::new(),
            packets: Vec::new(),
            context: Context::default(),
        };
        bag.give(c, item, count)?;
        db.execute(
            "DELETE FROM character_inventory WHERE account='test' AND slot=0",
            [],
        )?;
        for (i, entry) in bag.bag.iter().enumerate() {
            if entry.id != 0 {
                db.execute(
                    "INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES ('test',0,?1,?2,?3,?4)",
                    params![i, entry.id, entry.durability, entry.count],
                )?;
            }
        }
        self.s.inventory = bag.bag;
        Ok(())
    }

    async fn send(&mut self, packet: &[u8]) {
        self.s.combat.max_weight = self.weight_limit;
        handle(
            &mut self.socket,
            self.peer,
            &self.lobby,
            "test",
            &mut self.s,
            packet,
        )
        .await;
    }

    async fn quest(&mut self, op: u8, helper: u32) {
        let mut p = vec![0x64, op];
        p.extend(helper.to_le_bytes());
        self.send(&p).await;
    }

    /// Replies to the open dialog with the menu slot bound to `event`.
    async fn choose(&mut self, event: i32) -> anyhow::Result<()> {
        let context = self
            .s
            .npc_dialog
            .clone()
            .ok_or_else(|| anyhow::anyhow!("no dialog"))?;
        let index = context
            .choices
            .iter()
            .position(|c| *c == event)
            .ok_or_else(|| anyhow::anyhow!("menu lacks event {event}: {:?}", context.choices))?;
        let mut p = vec![0x55, index as u8, context.file.len() as u8];
        p.extend(context.file.as_bytes());
        self.send(&p).await;
        Ok(())
    }

    async fn click(&mut self, prototype: u16) -> anyhow::Result<()> {
        let merchant = self
            .lobby
            .merchants
            .iter()
            .find(|m| m.prototype == prototype)
            .ok_or_else(|| anyhow::anyhow!("NPC {prototype} is not populated"))?;
        let (id, position) = (merchant.id, merchant.position);
        self.s.position = position;
        let mut p = vec![0x20];
        p.extend(id.to_le_bytes());
        self.send(&p).await;
        Ok(())
    }

    fn go_to(&mut self, prototype: u16) -> anyhow::Result<()> {
        let merchant = self
            .lobby
            .merchants
            .iter()
            .find(|m| m.prototype == prototype)
            .ok_or_else(|| anyhow::anyhow!("NPC {prototype} is not populated"))?;
        self.s.position = merchant.position;
        Ok(())
    }

    /// The offer helper and the native list entry the client would send. Some
    /// quests (66, 67, 925) only define their offer as the status-4 helper.
    fn entry(&self, flag: u16) -> Option<(Helper, Helper)> {
        let offer = [0, 4].iter().find_map(|status| self.offer(flag, *status))?;
        let entry = self
            .all
            .iter()
            .find(|h| {
                h.flag == flag
                    && h.npc == offer.npc
                    && h.status == 255
                    && h.level <= self.s.progress.level
                    && eligible(h, &self.s)
            })
            .unwrap_or(offer);
        Some((offer.clone(), entry.clone()))
    }

    fn offer(&self, flag: u16, status: u8) -> Option<&Helper> {
        self.all.iter().find(|h| {
            h.flag == flag
                && h.status == status
                && h.level <= self.s.progress.level
                && offerable(h, &self.s)
                && self.lobby.merchants.iter().any(|m| m.prototype == h.npc)
                && database_quest_script(
                    &self.all,
                    &Context {
                        helper: h.id,
                        ..Context::default()
                    },
                )
                .is_some()
        })
    }

    /// Producer quests for an item, restricted to this character's variants.
    fn producer(&self, item: u32) -> Option<u16> {
        let db = self.db();
        [112, 113, 212, 213]
            .iter()
            .chain(REPEATABLE_QUESTS)
            .copied()
            .find(|flag| {
                self.entry(*flag).is_some_and(|(offer, _)| {
                    exchange_row(&db, offer.exchange)
                        .2
                        .iter()
                        .any(|(id, _)| *id == item)
                })
            })
    }

    /// Provides `count` of an item: crafted through its quest, otherwise seeded.
    fn provide<'a>(
        &'a mut self,
        item: u32,
        count: u32,
        depth: u8,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + 'a>> {
        Box::pin(async move {
            if depth > 0
                && item != 900000000
                && let Some(flag) = self.producer(item)
            {
                for _ in 0..count {
                    if self.count(item) >= count {
                        break;
                    }
                    self.walk(flag, depth - 1).await?;
                }
                anyhow::ensure!(
                    self.count(item) >= count,
                    "quest {flag} did not craft {item}"
                );
                return Ok(());
            }
            self.seed(item, count)
        })
    }

    /// Offer -> accept -> objectives -> turn-in for one quest flag.
    async fn walk(&mut self, flag: u16, depth: u8) -> anyhow::Result<u8> {
        let (offer, entry) = self
            .entry(flag)
            .ok_or_else(|| anyhow::anyhow!("no synthesized offer for this character"))?;
        let before = self.state(flag);
        anyhow::ensure!(matches!(before, 0 | 4), "quest already in state {before}");
        self.go_to(offer.npc)?;
        self.quest(3, entry.id).await;
        anyhow::ensure!(
            self.s
                .npc_dialog
                .as_ref()
                .is_some_and(|c| c.choices.contains(&ACCEPT)),
            "native list entry {} did not open the offer",
            entry.id
        );
        self.quest(6, entry.id).await;
        anyhow::ensure!(self.state(flag) == 1, "accept failed");
        if let Some(&(_, item)) = ACCEPT_ITEMS.iter().find(|(f, _)| *f == flag) {
            anyhow::ensure!(self.count(item) >= 1, "accept item {item} missing");
        }
        let (kind, origins, rewards) = exchange_row(&self.db(), offer.exchange);
        for &(item, count) in &origins {
            if matches!(item, 900005000 | 900008000) {
                let row: String = self.db().query_row(
                    "SELECT data FROM world_reference_rules WHERE table_name='QUEST_MONSTER' AND rule_id=?1",
                    [count],
                    |r| r.get(0),
                )?;
                let row: serde_json::Value = serde_json::from_str(&row)?;
                for group in 1..=4 {
                    let target = number(&row, &format!("sNum{group}a")) as u16;
                    for _ in 0..number(&row, &format!("sCount{group}")) {
                        let db = self.db();
                        if item == 900008000 {
                            let tx = db.unchecked_transaction()?;
                            crate::quests::player_kill(&tx, "test", 0, target as u8)?;
                            tx.commit()?;
                        } else {
                            crate::quests::kill(&db, "test", 0, target)?;
                        }
                    }
                }
            } else if !(item == 900000000 && self.count(item) >= count) {
                let have = self.count(item);
                if have < count {
                    self.provide(item, count, depth).await?;
                }
            }
        }
        let held: Vec<u32> = rewards.iter().map(|(id, _)| self.count(*id)).collect();
        let (xp, np) = (self.s.rewards.experience, self.s.rewards.loyalty);
        let level = self.s.progress.level;
        self.go_to(offer.npc)?;
        self.quest(3, entry.id).await;
        self.choose(TURN_IN).await?;
        let after = self.state(flag);
        let expected = if REPEATABLE_QUESTS.contains(&flag) {
            4
        } else {
            2
        };
        anyhow::ensure!(after == expected, "turn-in left state {after}");
        if matches!(kind, 0 | 10 | 11 | 12) {
            let paid = if kind == 12 {
                &rewards[..1]
            } else {
                &rewards[..]
            };
            for (i, &(item, count)) in paid.iter().enumerate() {
                match item {
                    900001000 => anyhow::ensure!(
                        self.s.rewards.experience != xp || self.s.progress.level != level,
                        "experience reward missing"
                    ),
                    900002000 | 900003000 => anyhow::ensure!(
                        self.s.rewards.loyalty == np.saturating_add(count).min(2100000000),
                        "national point reward mismatch"
                    ),
                    _ if MARKER_ITEMS.contains(&item) => {
                        anyhow::ensure!(self.count(item) == 0, "marker {item} entered the bag")
                    }
                    _ => {
                        let consumed = origins
                            .iter()
                            .filter(|(id, _)| *id == item)
                            .map(|(_, n)| *n)
                            .sum::<u32>();
                        let item = if let Some(c) = self.lobby.combat.as_ref()
                            && let Some(compatible) = skeleton_priest_reward(c, offer.exchange)
                            && item == 285002292
                        {
                            compatible
                        } else {
                            item
                        };
                        anyhow::ensure!(
                            self.count(item) + consumed >= held[i] + count,
                            "item reward {item} missing"
                        );
                    }
                }
            }
        }
        // Replaying the confirmation must not pay again.
        let snapshot = self.wallet();
        let _ = self.choose(TURN_IN).await;
        anyhow::ensure!(snapshot == self.wallet(), "replayed turn-in paid again");
        anyhow::ensure!(self.state(flag) == expected, "replay changed the state");
        Ok(after)
    }
}

/// Class code for a job group (1..4); novices for master promotion.
fn class_for(nation: u16, job: u16, novice: bool) -> u16 {
    nation * 100 + job * 2 + if novice { 3 } else { 4 }
}

#[tokio::test]
async fn every_synthesized_quest_walks_from_native_list_to_single_reward() {
    let Some(mut h) = harness().await else {
        return;
    };
    let mut variants = std::collections::BTreeSet::new();
    for helper in h
        .all
        .iter()
        .filter(|x| matches!(x.status, 0 | 4) && x.flag > 0)
    {
        // 406 and the suppression entries 600/603/605 have dedicated tests;
        // unpopulated NPCs are listed gaps.
        if matches!(helper.flag, 406 | 600 | 603 | 605)
            || !h.lobby.merchants.iter().any(|m| m.prototype == helper.npc)
            || database_quest_script(
                &h.all,
                &Context {
                    helper: helper.id,
                    ..Context::default()
                },
            )
            .is_none()
        {
            continue;
        }
        let jobs = if (1..=4).contains(&helper.class) {
            vec![u16::from(helper.class)]
        } else {
            vec![1]
        };
        let nations = match helper.nation {
            1 | 2 => vec![u16::from(helper.nation)],
            _ => vec![1, 2],
        };
        for nation in nations {
            for &job in &jobs {
                variants.insert((helper.flag, nation, job, helper.promotion, helper.level));
            }
        }
    }
    let mut report = Vec::new();
    let mut failures = Vec::new();
    for (flag, nation, job, novice, level) in variants {
        // One level above the helper avoids its same-level experience gate.
        h.prepare(
            class_for(nation, job, novice),
            level.saturating_add(1).clamp(1, 80),
        );
        let result = h.walk(flag, 0).await;
        if let Err(error) = &result {
            failures.push(format!("{flag}/{nation}/{job}: {error}"));
        }
        report.push(serde_json::json!({"flag":flag,"nation":nation,"job":job,"result":result.map_or_else(|e|e.to_string(),|s|format!("state {s}"))}));
    }
    std::fs::write(
        "../../logs/quest-walkthrough-audit.json",
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
    eprintln!("Quest walkthroughs: {} cases", report.len());
    assert!(report.len() > 150, "expected broad reference-data coverage");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[tokio::test]
async fn every_class_masters_and_unlocks_all_skill_quests_from_raw_drops() {
    let Some(mut h) = harness().await else {
        return;
    };
    let catalog = crate::skills::Catalog::load(&reko_common::game_dir()).unwrap();
    let skills: [&[u16]; 4] = [
        &[51, 510, 511],
        &[52, 512, 513, 514],
        &[53, 515, 516, 517],
        &[54, 518, 519, 520, 521, 522, 523],
    ];
    for nation in 1..=2u16 {
        for job in 1..=4u16 {
            let novice = class_for(nation, job, true);
            h.prepare(novice, 80);
            // A novice sees no skill-unlock offer and a master no promotion.
            assert!(h.entry(skills[usize::from(job - 1)][0]).is_none());
            h.walk(408, 3)
                .await
                .unwrap_or_else(|e| panic!("408 {novice}: {e}"));
            let master = novice + 1;
            assert_eq!(h.s.character.class, master);
            {
                let db = h.db();
                let saved: u16 = db
                    .query_row(
                        "SELECT class FROM lobby_characters WHERE account='test' AND slot=0",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(saved, master);
                assert!(crate::quests::completed(&db, "test", 0, 408).unwrap());
                assert!(crate::quests::completed(&db, "test", 0, job).unwrap());
                assert!(
                    crate::progress::allocate(&db, "test", 0, master, 8)
                        .unwrap()
                        .1,
                    "master points open after promotion"
                );
            }
            assert!(h.entry(408).is_none(), "masters cannot repeat promotion");
            for &flag in skills[usize::from(job - 1)] {
                h.walk(flag, 3)
                    .await
                    .unwrap_or_else(|e| panic!("{flag} class {master}: {e}"));
                assert!(crate::quests::completed(&h.db(), "test", 0, flag).unwrap());
                assert!(
                    catalog.spells.values().any(|s| s.required_quest == flag),
                    "quest {flag} gates native skills"
                );
            }
        }
    }
}

#[tokio::test]
async fn repeatable_ingredients_reoffer_and_pay_each_time() {
    let Some(mut h) = harness().await else {
        return;
    };
    h.prepare(class_for(2, 3, false), 70);
    for round in 1..=3 {
        assert_eq!(h.walk(118, 0).await.unwrap(), 4);
        assert_eq!(h.count(379236000), round);
    }
}

/// Events of a reference script whose block saves a quest state.
fn saving_events(file: &str) -> Vec<i32> {
    let path = reko_common::quest_scripts_dir().join(file);
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.split("if (EVENT == ")
        .skip(1)
        .filter(|block| block.contains("SaveEvent"))
        .filter_map(|block| block.split(')').next()?.trim().parse().ok())
        .collect()
}

/// Clicks through a reference-script dialog. Riddle NPCs (the key sentinels)
/// offer a wrong answer that destroys the item, so a choice leading to a saved
/// state wins; otherwise the first (accept) choice is followed.
async fn click_through(h: &mut Harness, npc: u16, flag: u16, state: u8) -> anyhow::Result<()> {
    h.click(npc).await?;
    for _ in 0..4 {
        if h.state(flag) == state {
            return Ok(());
        }
        let context =
            h.s.npc_dialog
                .clone()
                .ok_or_else(|| anyhow::anyhow!("NPC {npc} has no dialog"))?;
        let saving = saving_events(&context.file);
        let next = context
            .choices
            .iter()
            .copied()
            .find(|c| saving.contains(c))
            .or_else(|| context.choices.first().copied())
            .filter(|c| *c >= 0)
            .ok_or_else(|| anyhow::anyhow!("NPC {npc} dialog ended early"))?;
        h.choose(next).await?;
    }
    anyhow::ensure!(
        h.state(flag) == state,
        "NPC {npc} did not save state {state}"
    );
    Ok(())
}

#[tokio::test]
async fn seven_key_suffering_and_reconnaissance_chains_complete_through_reference_npcs() {
    let Some(mut h) = harness().await else {
        return;
    };
    let scripts = reko_common::quest_scripts_dir();
    if !scripts.join("26051_key01.lua").exists() {
        unavailable::<()>("supplementary key scripts are absent");
        return;
    }
    for nation in 1..=2u16 {
        let base = if nation == 1 { 26051 } else { 16051 };
        // Level-50 seven keys: quest 9 hands over the order, seven sentinels swap keys.
        h.prepare(class_for(nation, 1, false), 60);
        let (offer, entry) = h.entry(9).unwrap();
        h.go_to(offer.npc).unwrap();
        h.quest(3, entry.id).await;
        h.quest(6, entry.id).await;
        assert_eq!(h.state(9), 1);
        assert_eq!(h.count(910050000), 1);
        for step in 0..7u16 {
            click_through(&mut h, base + step, 416 + step, 4)
                .await
                .unwrap_or_else(|e| panic!("key {step}: {e}"));
        }
        assert_eq!(h.count(910057000), 1);
        assert_eq!(h.count(910050000), 0);
        let xp = h.s.rewards.experience;
        let level = h.s.progress.level;
        h.go_to(offer.npc).unwrap();
        h.quest(3, entry.id).await;
        h.choose(TURN_IN).await.unwrap();
        assert_eq!(h.state(9), 2);
        assert_eq!(h.count(910057000), 0);
        assert!(h.s.rewards.experience != xp || h.s.progress.level != level);

        // Quest 430: the Book of Suffering through seven certificates.
        h.prepare(class_for(nation, 2, false), 70);
        let (offer, entry) = h.entry(430).unwrap();
        h.go_to(offer.npc).unwrap();
        h.quest(3, entry.id).await;
        h.quest(6, entry.id).await;
        assert_eq!(h.count(910127000), 1);
        let watch = if nation == 1 { 24417 } else { 14417 };
        for step in 0..7u16 {
            click_through(&mut h, watch + step, 431 + step, 4)
                .await
                .unwrap_or_else(|e| panic!("certificate {step}: {e}"));
        }
        assert_eq!(h.count(910134000), 1);
        h.go_to(offer.npc).unwrap();
        h.quest(3, entry.id).await;
        h.choose(TURN_IN).await.unwrap();
        assert_eq!(h.state(430), 2);
        for item in [910139000, 910140000, 910141000, 910142000] {
            assert_eq!(h.count(item), 1);
        }

        // Quest 8: the order is exchanged by the Recon for its report.
        h.prepare(class_for(nation, 3, false), 30);
        let (offer, entry) = h.entry(8).unwrap();
        h.go_to(offer.npc).unwrap();
        h.quest(3, entry.id).await;
        h.quest(6, entry.id).await;
        assert_eq!(h.count(910044000), 1);
        let recon = if nation == 1 { 21051 } else { 11051 };
        let recon_flag = if nation == 1 { 237 } else { 137 };
        click_through(&mut h, recon, recon_flag, 2).await.unwrap();
        assert_eq!(h.count(910041000), 1);
        h.seed(910040000, 5).unwrap();
        h.go_to(offer.npc).unwrap();
        h.quest(3, entry.id).await;
        h.choose(TURN_IN).await.unwrap();
        assert_eq!(h.state(8), 2);
    }
}

#[tokio::test]
async fn opposing_nation_kills_complete_pvp_quests_and_own_nation_kills_do_not() {
    let Some(mut h) = harness().await else {
        return;
    };
    for (flag, nation) in [(438u16, 1u16), (439, 1), (442, 2), (443, 2)] {
        h.prepare(class_for(nation, 1, false), 70);
        let (offer, entry) = h.entry(flag).unwrap();
        h.go_to(offer.npc).unwrap();
        h.quest(3, entry.id).await;
        h.quest(6, entry.id).await;
        assert_eq!(h.state(flag), 1);
        {
            let db = h.db();
            let tx = db.unchecked_transaction().unwrap();
            let own = crate::quests::player_kill(&tx, "test", 0, nation as u8).unwrap();
            assert!(own.is_empty(), "own-nation kills never count");
            tx.commit().unwrap();
        }
        h.walk_kills(flag, 3 - nation as u8);
        let xp = h.s.rewards.experience;
        let level = h.s.progress.level;
        h.go_to(offer.npc).unwrap();
        h.quest(3, entry.id).await;
        h.choose(TURN_IN).await.unwrap();
        assert_eq!(h.state(flag), 2);
        assert!(h.s.rewards.experience != xp || h.s.progress.level != level);
    }
}

impl Harness {
    fn walk_kills(&self, flag: u16, victim: u8) {
        let required: u8 = self
            .db()
            .query_row(
                "SELECT CAST(json_extract(data,'$.sCount1') AS INTEGER) FROM world_reference_rules WHERE table_name='QUEST_MONSTER' AND rule_id=?1",
                [flag],
                |r| r.get(0),
            )
            .unwrap();
        for _ in 0..required {
            let db = self.db();
            let tx = db.unchecked_transaction().unwrap();
            assert!(
                !crate::quests::player_kill(&tx, "test", 0, victim)
                    .unwrap()
                    .is_empty()
            );
            tx.commit().unwrap();
        }
        assert_eq!(
            crate::quests::counts(&self.db(), "test", 0, flag).unwrap()[0],
            required
        );
    }
}

#[test]
fn every_quest_monster_target_is_spawned_or_a_player_nation() {
    let path = std::path::Path::new("../../reko.db");
    if !path.exists() {
        unavailable::<()>("../../reko.db is absent");
        return;
    }
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut q = db
        .prepare("SELECT rule_id,data FROM world_reference_rules WHERE table_name='QUEST_MONSTER' AND rule_id IN (SELECT CAST(json_extract(data,'$.sEventDataIndex') AS INTEGER) FROM world_reference_rules WHERE table_name='QUEST_HELPER')")
        .unwrap();
    let mut missing = Vec::new();
    for row in q
        .query_map([], |r| Ok((r.get::<_, u16>(0)?, r.get::<_, String>(1)?)))
        .unwrap()
    {
        let (quest, data) = row.unwrap();
        let v: serde_json::Value = serde_json::from_str(&data).unwrap();
        for group in 1..=4 {
            if number(&v, &format!("sCount{group}")) == 0 {
                continue;
            }
            let targets: Vec<i64> = ['a', 'b', 'c', 'd']
                .iter()
                .map(|part| number(&v, &format!("sNum{group}{part}")))
                .filter(|n| *n != 0)
                .collect();
            let reachable = targets.iter().any(|&t| {
                matches!(t, 1 | 2)
                    || db
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM world_spawns WHERE prototype=?1)",
                            [t],
                            |r| r.get::<_, bool>(0),
                        )
                        .unwrap()
            });
            if !reachable {
                missing.push((quest, group, targets));
            }
        }
    }
    assert!(missing.is_empty(), "unspawned quest targets: {missing:?}");
}

// ---------------------------------------------------------------------------
// Round 2: real-source walkthroughs. Inputs are bought at the RE-KO shops or
// looted from spawned monsters through the real drop rules; nothing is seeded.

impl Harness {
    /// Content migrations the test relies on must be applied to the save.
    fn require_migration(&self, revision: &str) {
        let applied: bool = self
            .source
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM reko_content_migrations WHERE revision=?1)",
                [revision],
                |r| r.get(0),
            )
            .unwrap_or(false);
        assert!(
            applied,
            "reko.db lacks content migration {revision}; run `python scripts/database_manager.py update`"
        );
    }

    /// Enters the destination after a script transfer, as the client would.
    fn arrive(&mut self) {
        self.s.entered = true;
        self.s.zone_loading = false;
    }

    /// Buys `count` of an item at a populated shop whose native selling group
    /// lists it (the rule `shops::trade` enforces), paying in Noah.
    fn buy(&mut self, item: u32, count: u32) -> anyhow::Result<()> {
        self.seed(900000000, 100_000_000)?;
        let c = self.lobby.combat.as_ref().unwrap();
        let (row, _) = c
            .item(item)
            .ok_or_else(|| anyhow::anyhow!("unknown item {item}"))?;
        let group = combat::integer(row, 35) as u32 * 1000 + item % 1000;
        let merchant = self
            .lobby
            .merchants
            .iter()
            .find(|m| m.group == group && matches!(m.kind, 21 | 22))
            .ok_or_else(|| anyhow::anyhow!("no shop sells {item}"))?;
        self.s.position = merchant.position;
        self.s.combat.max_weight = u16::MAX;
        let mut left = count;
        while left > 0 {
            let db = self.lobby.db.lock().unwrap();
            let bag = starter::inventory(&db, "test", 0)?;
            let pos = bag
                .iter()
                .position(|i| i.id == item)
                .or_else(|| bag.iter().position(|i| i.id == 0))
                .ok_or_else(|| anyhow::anyhow!("bag full"))?;
            let n = left.min(9999 - u32::from(bag[pos].count)) as u16;
            anyhow::ensure!(n > 0, "stack full");
            let mut payload = vec![0x21, 1];
            payload.extend(group.to_le_bytes());
            payload.extend(merchant.id.to_le_bytes());
            payload.extend(item.to_le_bytes());
            payload.push(pos as u8);
            payload.extend(n.to_le_bytes());
            let (bag, coins, _, _) =
                crate::shops::trade(&db, merchant, c, "test", &self.s, &payload)?;
            self.s.inventory = bag;
            self.s.coins = coins;
            left -= u32::from(n);
        }
        Ok(())
    }

    /// Kills an enabled spawn of `prototype` until `count` of `item` dropped.
    fn hunt(&mut self, prototype: u16, item: u32, count: u32) -> anyhow::Result<u32> {
        let spawned: bool = self.source.query_row(
            "SELECT EXISTS(SELECT 1 FROM world_spawns WHERE prototype=?1 AND monster=1 AND id NOT IN (SELECT entity_id FROM world_spawn_conditions WHERE enabled=0))",
            [prototype],
            |r| r.get(0),
        )?;
        anyhow::ensure!(spawned, "monster {prototype} is not spawned");
        let book = crate::loot::Book::load(&self.source, self.lobby.combat.as_ref().unwrap())?;
        for kills in 0..50_000 {
            if self.count(item) >= count {
                return Ok(kills);
            }
            book.kill_and_loot(&self.lobby, "test", &mut self.s, prototype, item)?;
        }
        anyhow::bail!("monster {prototype} never dropped {item}")
    }

    /// Registers this character and a partied partner standing beside it.
    fn party_with_partner(&mut self) -> u16 {
        let mut partner = self.s.clone();
        partner.player_id = self.s.player_id.wrapping_add(5000);
        partner.character.name = "Partner".into();
        {
            let mut db = self.lobby.db.lock().unwrap();
            // A saved character lets party travel persist the partner too.
            crate::characters::ensure_account(&db, "partner").unwrap();
            let _ = crate::characters::set_nation(&db, "partner", partner.character.nation());
            crate::characters::create(&mut db, "partner", &partner.character).unwrap();
        }
        let mut hub = self.lobby.social.lock().unwrap();
        hub.synchronize("test", &self.s);
        hub.synchronize("partner", &partner);
        hub.parties
            .insert(self.s.player_id, vec![self.s.player_id, partner.player_id]);
        hub.take_queue(partner.player_id);
        partner.player_id
    }

    fn told(&self, text: &str) -> bool {
        self.sent(text.as_bytes())
    }

    fn sent(&self, bytes: &[u8]) -> bool {
        self.received
            .lock()
            .unwrap()
            .windows(bytes.len())
            .any(|w| w == bytes)
    }

    /// A native reset-window request (`WIZ_CLASS_CHANGE`).
    async fn point_reset(&mut self, packet: &[u8]) {
        crate::stat_points::reset(
            &mut self.socket,
            self.peer,
            &self.lobby,
            "test",
            &mut self.s,
            packet,
        )
        .await;
    }
}

/// Waits briefly for the drain task to capture a reply.
async fn wait_for(h: &Harness, text: &str) -> bool {
    for _ in 0..100 {
        if h.told(text) {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    false
}

#[test]
fn capacity_refusals_name_the_bag_instead_of_missing_content() {
    let full = anyhow::Error::from(mlua::Error::external(anyhow::anyhow!("inventory full")));
    assert!(refusal_message(&full).contains("inventory is full"));
    let heavy = anyhow::anyhow!("inventory too heavy");
    assert!(refusal_message(&heavy).contains("too heavy"));
    let reward = anyhow::anyhow!("no compatible quest reward or free inventory slot");
    assert!(refusal_message(&reward).contains("No reward fits"));
    let other = anyhow::anyhow!("no matching event in supplied NPC script");
    assert!(refusal_message(&other).contains("unavailable"));
}

#[tokio::test]
async fn full_or_heavy_bag_refuses_quest_items_atomically_with_a_bag_message() {
    let Some(mut h) = harness().await else {
        return;
    };
    // Quest 9 hands over the seven-key order on acceptance.
    h.prepare(class_for(1, 1, false), 60);
    {
        let db = h.db();
        for pos in 0..28 {
            db.execute(
                "INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES ('test',0,?1,110110001,4000,1)",
                [pos],
            )
            .unwrap();
        }
    }
    let (offer, entry) = h.entry(9).unwrap();
    h.go_to(offer.npc).unwrap();
    h.quest(3, entry.id).await;
    h.quest(6, entry.id).await;
    assert_eq!(h.state(9), 0, "a full bag refuses the whole acceptance");
    assert!(wait_for(&h, "Your inventory is full").await);

    h.prepare(class_for(1, 1, false), 60);
    h.seed(389010000, 100).unwrap();
    assert!(h.lobby.combat.as_ref().unwrap().bag_weight(&h.s.inventory) > 0);
    h.weight_limit = 1;
    h.go_to(offer.npc).unwrap();
    h.quest(3, entry.id).await;
    h.quest(6, entry.id).await;
    assert_eq!(h.state(9), 0, "an overweight bag refuses the acceptance");
    assert!(wait_for(&h, "too heavy").await);
    h.weight_limit = u16::MAX;
}

#[tokio::test]
async fn master_and_first_job_changes_refresh_party_windows() {
    let Some(mut h) = harness().await else {
        return;
    };
    // 408: novice warrior to master.
    h.prepare(class_for(1, 1, true), 80);
    let partner = h.party_with_partner();
    h.walk(408, 3).await.unwrap();
    let class = class_for(1, 1, false);
    let expected = party_class_change(h.s.player_id, class);
    assert_eq!(expected[..2], [0x2f, 8]);
    let queue = h.lobby.social.lock().unwrap().take_queue(partner);
    assert!(
        queue.contains(&expected),
        "partner saw no master class change"
    );

    // 406: Kaishan's first job change for a level-10 beginner warrior.
    h.prepare(101, 10);
    let partner = h.party_with_partner();
    h.seed(900000000, 1_000_000).unwrap();
    h.click(18004).await.unwrap();
    h.choose(2147483001).await.unwrap();
    assert_eq!(h.s.character.class, 105);
    let queue = h.lobby.social.lock().unwrap().take_queue(partner);
    assert!(queue.contains(&party_class_change(h.s.player_id, 105)));
}

/// Waits briefly for the drain task to capture exact reply bytes.
async fn wait_bytes(h: &Harness, bytes: &[u8]) -> bool {
    for _ in 0..100 {
        if h.sent(bytes) {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    false
}

#[tokio::test]
async fn kaishan_redistribution_407_resets_stats_and_skills_once() {
    let Some(mut h) = harness().await else {
        return;
    };
    h.lobby.rules = crate::characters::CreationRules::load(&reko_common::game_dir()).unwrap();
    // Karus Tuarek hunter at level 40 with every point spent.
    h.prepare(107, 40);
    h.s.progress.points = [2, 0, 0, 0, 0, 30, 30, 0, 0];
    h.s.equipment = [starter::Item::default(); 14];
    {
        let db = h.db();
        crate::progress::save(&db, "test", 0, &h.s.progress).unwrap();
        db.execute("DELETE FROM character_equipment", []).unwrap();
    }
    let fee = crate::stat_points::reset_fee(40);
    h.seed(900000000, 2 * fee + 5).unwrap();
    h.go_to(18004).unwrap();

    // Without the NPC window the requests are ignored.
    h.point_reset(&[0x34, 3]).await;
    assert_eq!(h.count(900000000), 2 * fee + 5);

    h.quest(3, 4070).await;
    h.choose(408).await.unwrap();
    assert!(h.s.point_reset.is_some(), "Kaishan opened no reset window");
    assert!(wait_bytes(&h, &[0x34, 1]).await);

    let mut quote = vec![0x34, 5];
    quote.extend(fee.to_le_bytes());
    h.point_reset(&[0x34, 5, 1]).await;
    assert!(wait_bytes(&h, &quote).await, "no fee quote");

    h.point_reset(&[0x34, 3]).await;
    let stats: Vec<u8> = h
        .db()
        .query_row(
            "SELECT stats FROM lobby_characters WHERE account='test' AND slot=0",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stats, [60, 60, 70, 50, 50]);
    assert_eq!(h.s.character.stats, [60, 60, 70, 50, 50]);
    let budget = crate::stat_points::stat_budget(40);
    assert_eq!(budget, 127);
    assert_eq!(h.s.stat_points, budget);
    assert_eq!(
        crate::stat_points::load(&h.db(), "test", 0).unwrap(),
        budget
    );
    assert_eq!(h.count(900000000), fee + 5);
    assert_eq!(h.s.skills.max_hp, h.s.combat.hp);
    let mut success = vec![0x34, 3, 1];
    success.extend((fee + 5).to_le_bytes());
    success.extend([60, 0, 60, 0, 70, 0, 50, 0, 50, 0]);
    assert!(wait_bytes(&h, &success).await, "no stat reset reply");

    h.point_reset(&[0x34, 4]).await;
    let progress = crate::progress::load(&h.db(), "test", 0).unwrap();
    assert_eq!(progress.points, [62, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(h.s.progress.points, progress.points);
    assert_eq!(h.count(900000000), 5);
    let mut success = vec![0x34, 4, 1];
    success.extend(5u32.to_le_bytes());
    success.push(62);
    assert!(wait_bytes(&h, &success).await, "no skill reset reply");

    // Replays find nothing to reset and charge nothing.
    h.point_reset(&[0x34, 3]).await;
    h.point_reset(&[0x34, 4]).await;
    assert_eq!(h.count(900000000), 5);
    for sub in [3, 4] {
        let mut refusal = vec![0x34, sub, 2];
        refusal.extend(fee.to_le_bytes());
        assert!(wait_bytes(&h, &refusal).await, "no replay refusal {sub}");
    }

    // A spent point with too little Noah is refused without changes.
    assert!(
        crate::progress::allocate(&h.db(), "test", 0, 107, 5)
            .unwrap()
            .1
    );
    let progress = crate::progress::load(&h.db(), "test", 0).unwrap();
    h.s.progress = progress;
    h.point_reset(&[0x34, 4]).await;
    let mut refusal = vec![0x34, 4, 0];
    refusal.extend(fee.to_le_bytes());
    assert!(wait_bytes(&h, &refusal).await, "no Noah refusal");
    assert_eq!(
        crate::progress::load(&h.db(), "test", 0).unwrap().points[5],
        1
    );
    assert_eq!(h.count(900000000), 5);
}

#[tokio::test]
async fn pvp_quest_credit_follows_zone_rules_and_counts_damage_over_time_kills() {
    let Some(mut h) = harness().await else {
        return;
    };
    let mut gates = crate::events::Gates::default();
    assert!(crate::pvp::quest_kill_counts(&gates, 71, 1, 2));
    assert!(!crate::pvp::quest_kill_counts(&gates, 71, 1, 1));
    assert!(
        crate::pvp::quest_kill_counts(&gates, 69, 1, 2),
        "no snow war runs"
    );
    for zone in [48, 85] {
        assert!(!crate::pvp::quest_kill_counts(&gates, zone, 1, 2));
    }
    assert!(crate::pvp::quest_kill_counts(
        &gates,
        crate::events::DELOS,
        1,
        2
    ));
    gates.siege = Some(crate::events::SiegeGate {
        battle: true,
        owner: 0,
    });
    assert!(!crate::pvp::quest_kill_counts(
        &gates,
        crate::events::DELOS,
        1,
        2
    ));

    h.prepare(class_for(1, 1, false), 70);
    let (offer, entry) = h.entry(438).unwrap();
    h.go_to(offer.npc).unwrap();
    h.quest(3, entry.id).await;
    h.quest(6, entry.id).await;
    assert_eq!(h.state(438), 1);
    let mut victim = h.s.clone();
    victim.player_id = h.s.player_id.wrapping_add(6000);
    victim.character.class = class_for(2, 1, false);
    victim.character.race = 12;
    victim.character.name = "PvpVictim".into();
    {
        let mut db = h.db();
        crate::characters::ensure_account(&db, "PvpVictim").unwrap();
        crate::characters::set_nation(&db, "PvpVictim", 2).unwrap();
        crate::characters::create(&mut db, "PvpVictim", &victim.character).unwrap();
    }
    let count = |h: &Harness| crate::quests::counts(&h.db(), "test", 0, 438).unwrap()[0];
    for (zone, siege, credited) in [
        (71, false, true),
        (85, false, false),
        (30, true, false),
        (30, false, true),
    ] {
        h.s.position.zone = zone;
        victim.position = h.s.position;
        {
            let mut hub = h.lobby.social.lock().unwrap();
            hub.synchronize("test", &h.s);
            hub.events.gates.siege = siege.then_some(crate::events::SiegeGate {
                battle: true,
                owner: 0,
            });
        }
        let before = count(&h);
        crate::pvp::credit_periodic_kill(&h.lobby, h.s.player_id, "PvpVictim", &victim);
        assert_eq!(count(&h) > before, credited, "zone {zone} siege {siege}");
    }
}

#[tokio::test]
async fn helena_and_murka_brew_every_tier_from_both_native_entry_routes() {
    let Some(mut h) = harness().await else {
        return;
    };
    h.seeding = false;
    for (nation, npc, list) in [(2u16, 11810u16, 4002u32), (1, 21810, 4141)] {
        for via_list in [false, true] {
            for (tier, required, offer, confirm) in [
                (0, 30, 4007, 4008),
                (1, 40, 4010, 4011),
                (2, 50, 4013, 4014),
                (3, 60, 4016, 4017),
            ] {
                h.prepare(class_for(nation, 4, false), 60);
                h.s.progress.points[5] = required - 1;
                crate::progress::save(&h.db(), "test", 0, &h.s.progress).unwrap();
                h.click(npc).await.unwrap();
                assert!(
                    !h.s.npc_dialog.as_ref().unwrap().choices.contains(&offer),
                    "locked tier {tier}"
                );
                h.s.progress.points[5] = required;
                crate::progress::save(&h.db(), "test", 0, &h.s.progress).unwrap();
                h.buy(389010000, 3).unwrap();
                h.buy(379001000 + tier * 1000, 2).unwrap();
                if via_list {
                    h.go_to(npc).unwrap();
                    h.quest(3, list).await;
                } else {
                    h.click(npc).await.unwrap();
                }
                h.choose(offer).await.unwrap();
                h.choose(confirm).await.unwrap();
                assert_eq!(
                    h.count(389011000 + tier * 1000),
                    2,
                    "tier {tier}, nation {nation}, list {via_list}"
                );
                assert_eq!(h.count(389010000), 1);
                assert_eq!(h.count(379001000 + tier * 1000), 0);
                let before = h.wallet();
                assert!(h.choose(confirm).await.is_err(), "confirmation replay");
                assert_eq!(h.wallet(), before);
            }
        }
    }
}

async fn wait_for_brewing_talk(h: &Harness, talk: u32) {
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            if h.received
                .lock()
                .unwrap()
                .windows(4)
                .any(|v| v == talk.to_le_bytes())
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("native brewing feedback was not received");
}

#[tokio::test]
async fn priest_brewing_rejects_other_jobs_and_explains_missing_materials() {
    let Some(mut h) = harness().await else {
        return;
    };
    h.seeding = false;
    for (nation, npc, water_talk, prayer_talk) in
        [(1u16, 21810u16, 4148u32, 4149u32), (2, 11810, 4010, 4011)]
    {
        for job in [1, 2, 3] {
            h.prepare(class_for(nation, job, false), 60);
            h.s.progress.points[5] = 60;
            crate::progress::save(&h.db(), "test", 0, &h.s.progress).unwrap();
            h.click(npc).await.unwrap();
            assert!(!h.s.npc_dialog.as_ref().unwrap().choices.contains(&4007));
        }
        h.prepare(class_for(nation, 4, false), 60);
        h.s.progress.points[5] = 60;
        crate::progress::save(&h.db(), "test", 0, &h.s.progress).unwrap();
        h.click(npc).await.unwrap();
        h.choose(4007).await.unwrap();
        wait_for_brewing_talk(&h, water_talk).await;
        assert_eq!(h.count(389011000), 0);
        h.buy(389010000, 1).unwrap();
        h.received.lock().unwrap().clear();
        h.click(npc).await.unwrap();
        h.choose(4007).await.unwrap();
        wait_for_brewing_talk(&h, prayer_talk).await;
        assert_eq!(h.count(389010000), 1);
        assert_eq!(h.count(389011000), 0);
    }
}

#[tokio::test]
async fn sundries_refuse_owner_excluded_quest_ingredients() {
    let Some(mut h) = harness().await else {
        return;
    };
    h.require_migration("032-sundries-shop-items");
    h.seeding = false;
    // Owner rule (migration 032): Black silk spool (125/225), Rotten Eye (564),
    // Ork Talisman (569) and Teeth of Bandicoot (102) are no longer sold.
    for (nation, item) in [
        (2u16, 379252000u32),
        (1, 379274000),
        (2, 379277000),
        (1, 379078000),
    ] {
        h.prepare(class_for(nation, 1, false), 40);
        assert!(h.buy(item, 1).is_err(), "item {item} still sold");
        assert_eq!(h.count(item), 0);
    }
    // Control: an item still on the sundries list sells.
    h.prepare(class_for(1, 1, false), 40);
    h.buy(379001000, 1).unwrap();
    assert_eq!(h.count(379001000), 1);
}

#[tokio::test]
async fn dusk_orc_ork_talisman_completes_569() {
    let Some(mut h) = harness().await else {
        return;
    };
    h.require_migration("033-orc-talisman-drop");
    h.seeding = false;
    for nation in [1u16, 2] {
        h.prepare(class_for(nation, 1, false), 42);
        h.hunt(1672, 379277000, 7).unwrap();
        assert_eq!(h.walk(569, 0).await.unwrap(), 2, "quest 569/{nation}");
    }
}

#[tokio::test]
async fn looted_drops_complete_bandicoot_lich_and_rabuma_quests() {
    let Some(mut h) = harness().await else {
        return;
    };
    h.require_migration("014-quest-content");
    h.seeding = false;
    // 102: Wild Bandicoot 851 in Moradon drops Teeth of Bandicoot again.
    h.prepare(class_for(2, 2, false), 10);
    h.hunt(851, 379078000, 3).unwrap();
    assert_eq!(h.walk(102, 0).await.unwrap(), 2);
    // 69: Karus needs El Morad Symbols from LICH 4501, El Morad Karus ones from 4551.
    for (nation, lich, symbol) in [(1u16, 4501u16, 910090000u32), (2, 4551, 910091000)] {
        h.prepare(class_for(nation, 3, false), 51);
        h.hunt(lich, symbol, 1).unwrap();
        assert_eq!(h.walk(69, 0).await.unwrap(), 2, "69 for nation {nation}");
    }
    let lich_zone: u8 = h
        .source
        .query_row(
            "SELECT zone FROM world_spawns WHERE prototype=4501 LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(lich_zone, 2);
    // 600: Kugar sends the player into MSS I (zone 81); boss Rabuma drops the proof.
    for nation in 1..=2u16 {
        h.prepare(class_for(nation, 1, false), 6);
        let (offer, entry) = h.entry(600).unwrap();
        h.go_to(offer.npc).unwrap();
        h.quest(3, entry.id).await;
        h.quest(6, entry.id).await;
        assert_eq!(h.state(600), 1);
        assert_eq!(h.s.position.zone, 81, "accepting enters MSS I");
        h.arrive();
        h.hunt(7003, 910117000, 1).unwrap();
        h.go_to(offer.npc).unwrap();
        h.quest(3, entry.id).await;
        h.choose(TURN_IN).await.unwrap();
        assert_eq!(h.state(600), 2);
        assert_eq!((h.count(910115000), h.count(910116000)), (1, 1));
    }
}

#[tokio::test]
async fn spy_scripts_hand_out_secret_scrolls_for_63_and_64() {
    let Some(mut h) = harness().await else {
        return;
    };
    // The spies stand in the Lunar War zones 61-63, open only during the war;
    // this walks the script level.
    h.seeding = false;
    for nation in 1..=2u16 {
        let spy = if nation == 1 { 24408 } else { 14408 };
        for (flag, scroll, give) in [(63u16, 910084000u32, 120), (64, 910085000, 140)] {
            h.prepare(class_for(nation, 1, false), 41);
            let (offer, entry) = h.entry(flag).unwrap();
            h.go_to(offer.npc).unwrap();
            h.quest(3, entry.id).await;
            h.quest(6, entry.id).await;
            assert_eq!(h.state(flag), 1);
            let active = h
                .all
                .iter()
                .find(|x| x.npc == spy && x.flag == flag && x.status == 1)
                .unwrap()
                .id;
            h.click(spy).await.unwrap();
            assert!(matches!(h.s.position.zone, 61..=63));
            h.quest(3, active).await;
            h.choose(give).await.unwrap();
            assert_eq!(
                (h.state(flag), h.count(scroll)),
                (3, 1),
                "spy {spy} quest {flag}"
            );
            let xp = h.s.rewards.experience;
            h.go_to(offer.npc).unwrap();
            h.quest(3, entry.id).await;
            h.choose(TURN_IN).await.unwrap();
            assert_eq!(h.state(flag), 2);
            assert!(h.s.rewards.experience != xp || h.s.progress.level != 41);
        }
    }
}

#[tokio::test]
async fn rothen_forges_the_lost_room_key_and_sends_the_party_inside() {
    let Some(mut h) = harness().await else {
        return;
    };
    h.seeding = false;
    h.prepare(class_for(1, 1, false), 61);
    for (prototype, item) in [
        (5851u16, 389160000u32),
        (5951, 389161000),
        (6051, 389162000),
        (6151, 389163000),
        (6251, 389164000),
        (6351, 389165000),
        (6451, 389166000),
    ] {
        h.hunt(prototype, item, 1).unwrap();
    }
    // 423: four fragments become the key (1453 helper 4245, exchange 478 items).
    h.click(16095).await.unwrap();
    h.choose(502).await.unwrap();
    h.choose(503).await.unwrap();
    assert_eq!((h.state(423), h.count(389190000)), (4, 1));
    // 424: the key and three more fragments open the room for the party.
    let partner = h.party_with_partner();
    h.click(16095).await.unwrap();
    h.choose(502).await.unwrap();
    h.choose(506).await.unwrap();
    assert_eq!(h.state(424), 4);
    assert_eq!(h.count(389190000), 0);
    assert_eq!(
        (h.s.position.zone, h.s.position.x, h.s.position.z),
        (31, 9400, 1860)
    );
    let hub = h.lobby.social.lock().unwrap();
    assert_eq!(
        hub.transfers.get(&partner).map(|p| (p.zone, p.x, p.z)),
        Some((31, 9400, 1860))
    );
}

impl Harness {
    /// Replies to the open dialog with the menu slot bound to `event` and the
    /// reward selection the native client appends after the script file name.
    async fn choose_reward(&mut self, event: i32, selection: u8) -> anyhow::Result<()> {
        let context = self
            .s
            .npc_dialog
            .clone()
            .ok_or_else(|| anyhow::anyhow!("no dialog"))?;
        let index = context
            .choices
            .iter()
            .position(|c| *c == event)
            .ok_or_else(|| anyhow::anyhow!("menu lacks event {event}: {:?}", context.choices))?;
        let mut p = vec![0x55, index as u8, context.file.len() as u8];
        p.extend(context.file.as_bytes());
        p.push(selection);
        self.send(&p).await;
        Ok(())
    }
}

/// The level-70 "<selfname>" weapon quest (flag 441 El Morad / 440 Karus): the
/// script passes its dialog id to `CountMonsterQuestSub`, so the kill counters
/// stored under the quest flag must still be found.
#[tokio::test]
async fn level_70_selfname_weapon_quest_pays_the_selected_class_weapon_once() {
    let Some(mut h) = harness().await else {
        return;
    };
    // (nation, flag, kill targets, per base class (job, reward exchange, weapons))
    let nations: [(u16, u16, [u16; 4], [u32; 4]); 2] = [
        (1, 440, [7018, 7019, 7022, 7021], [493, 494, 495, 496]),
        (2, 441, [7025, 7029, 7027, 7028], [497, 498, 499, 500]),
    ];
    let weapons: [&[u32]; 4] = [
        &[910120350, 910121300, 910126544],
        &[910119300, 910122350],
        &[910123355, 910124351],
        &[910125324, 910126544],
    ];
    for (nation, flag, targets, exchanges) in nations {
        for job in 1..=4u16 {
            let rewards = weapons[usize::from(job) - 1];
            // Master classes and novices (stage 5..12) share the base class branch.
            for novice in [false, true] {
                for (selected, &weapon) in rewards.iter().enumerate() {
                    let class = class_for(nation, job, novice);
                    h.prepare(class, 70);
                    let exchange = exchanges[usize::from(job) - 1];
                    let (kind, _, listed) = exchange_row(&h.db(), exchange);
                    assert_eq!(kind, 12);
                    assert_eq!(
                        listed.iter().map(|r| r.0).collect::<Vec<_>>(),
                        rewards,
                        "class {class} exchange {exchange}"
                    );
                    let catalog = h.lobby.combat.as_ref().unwrap();
                    let (_, extension) = catalog
                        .item(weapon)
                        .unwrap_or_else(|| panic!("client catalog lacks item {weapon}"));
                    assert!(
                        extension.is_some(),
                        "client catalog lacks the extension of item {weapon}"
                    );

                    let (offer, entry) = h.entry(flag).unwrap_or_else(|| {
                        panic!("class {class}: no offer for quest {flag} at level 70")
                    });
                    assert_eq!(h.state(flag), 0);
                    h.go_to(offer.npc).unwrap();
                    h.quest(3, entry.id).await;
                    assert!(
                        h.s.npc_dialog
                            .as_ref()
                            .is_some_and(|c| c.choices.contains(&ACCEPT)),
                        "class {class}: list entry {} did not open the offer",
                        entry.id
                    );
                    h.quest(6, entry.id).await;
                    assert_eq!(h.state(flag), 1, "class {class}: accept failed");

                    // Talking before any kill must not turn the quest in.
                    h.quest(3, entry.id).await;
                    assert!(
                        !h.s.npc_dialog
                            .as_ref()
                            .is_some_and(|c| c.choices.contains(&TURN_IN)),
                        "class {class}: reward offered without kills"
                    );
                    for target in targets {
                        crate::quests::kill(&h.db(), "test", 0, target).unwrap();
                    }
                    assert_eq!(
                        crate::quests::counts(&h.db(), "test", 0, flag).unwrap(),
                        [1, 1, 1, 1]
                    );

                    h.go_to(offer.npc).unwrap();
                    h.quest(3, entry.id).await;
                    h.choose_reward(TURN_IN, selected as u8)
                        .await
                        .unwrap_or_else(|e| {
                            panic!("class {class}: reward menu missing after kills: {e}")
                        });
                    assert_eq!(h.state(flag), 2, "class {class}: quest not completed");
                    for &other in rewards {
                        let expected = u32::from(other == weapon);
                        assert_eq!(
                            h.count(other),
                            expected,
                            "class {class} choice {selected}: item {other}"
                        );
                    }
                    let bag = starter::inventory(&h.db(), "test", 0).unwrap();
                    assert_eq!(bag.iter().filter(|i| i.id != 0).count(), 1);

                    // Neither a replayed confirmation nor a new talk pays again.
                    let _ = h.choose_reward(TURN_IN, selected as u8).await;
                    h.go_to(offer.npc).unwrap();
                    h.quest(3, entry.id).await;
                    let _ = h.choose_reward(TURN_IN, selected as u8).await;
                    h.quest(6, entry.id).await;
                    assert_eq!(h.state(flag), 2, "class {class}: quest repeated");
                    assert_eq!(
                        starter::inventory(&h.db(), "test", 0)
                            .unwrap()
                            .iter()
                            .filter(|i| i.id != 0)
                            .count(),
                        1,
                        "class {class}: weapon paid twice"
                    );
                }
            }
        }
    }
}

#[test]
fn level_70_selfname_quest_monsters_spawn_in_the_nation_zones() {
    let path = std::path::Path::new("../../reko.db");
    if !path.exists() {
        unavailable::<()>("../../reko.db is absent");
        return;
    }
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    for (zone, targets) in [
        (11u16, [7018u16, 7019, 7021, 7022]),
        (12, [7025, 7027, 7028, 7029]),
    ] {
        for target in targets {
            let spawned: bool = db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM world_spawns WHERE prototype=?1 AND zone=?2 AND monster=1)",
                    params![target, zone],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(
                spawned,
                "quest monster {target} does not spawn in zone {zone}"
            );
        }
    }
}

/// With no talk text on its helpers the quest falls back to the reference Lua
/// script, which passes its dialog id (339/338) to `CountMonsterQuestSub`
/// instead of the quest flag: the counters must still resolve.
#[tokio::test]
async fn level_70_selfname_reference_script_counts_kills_under_the_quest_flag() {
    let Some(mut h) = harness().await else {
        return;
    };
    for (nation, flag, targets, weapon) in [
        (1u16, 440u16, [7018u16, 7019, 7022, 7021], 910120350u32),
        (2, 441, [7025, 7029, 7027, 7028], 910120350),
    ] {
        {
            let db = h.db();
            db.execute(
                "UPDATE world_reference_rules SET data=json_set(data,'$.nEventTalkIndex','0') WHERE table_name='QUEST_HELPER' AND json_extract(data,'$.sEventDataIndex')=?1",
                [flag.to_string()],
            )
            .unwrap();
            let all = helpers(&db).unwrap();
            drop(db);
            h.all = all;
        }
        h.prepare(class_for(nation, 1, false), 70);
        let offer = h
            .all
            .iter()
            .find(|x| x.flag == flag && x.status == 0 && offerable(x, &h.s))
            .unwrap()
            .clone();
        assert!(
            database_quest_script(
                &h.all,
                &Context {
                    helper: offer.id,
                    ..Context::default()
                }
            )
            .is_none(),
            "the reference script must own this quest"
        );
        let active = h
            .all
            .iter()
            .find(|x| {
                x.flag == flag
                    && x.status == 1
                    && x.class == offer.class
                    && x.nation == offer.nation
            })
            .unwrap()
            .clone();
        h.go_to(offer.npc).unwrap();
        h.quest(3, offer.id).await;
        h.choose(633).await.unwrap();
        assert_eq!(h.state(flag), 1, "script accept failed");
        h.quest(3, active.id).await;
        assert!(
            h.s.npc_dialog
                .as_ref()
                .is_some_and(|c| !c.choices.contains(&637)),
            "reward offered without kills"
        );
        for target in targets {
            crate::quests::kill(&h.db(), "test", 0, target).unwrap();
        }
        h.go_to(offer.npc).unwrap();
        h.quest(3, active.id).await;
        h.choose_reward(637, 0).await.unwrap();
        assert_eq!(h.state(flag), 2);
        assert_eq!(h.count(weapon), 1);
    }
}

/// Class skill-scroll quests (data-built from the 1453 tables): each must walk
/// from the native list to its single scroll, for both nations.
#[tokio::test]
async fn class_skill_scroll_quests_pay_their_scroll_in_both_nations() {
    let Some(mut h) = harness().await else {
        return;
    };
    // (job, El Morad flag, Karus flag, scroll)
    let scrolls: [(u16, u16, u16, u32); 6] = [
        (3, 119, 219, 379069000), // mage 53 Spell of Thorn
        (3, 122, 222, 379070000), // mage 56 Spell of Impact
        (3, 115, 215, 379065000), // mage 61 Absolute Power
        (1, 310, 310, 379063000), // warrior 61 Scream
        (2, 313, 313, 379064000), // rogue 61 Magic Shield
        (4, 307, 307, 379066000), // priest 61 Judgment
    ];
    for (job, elmorad, karus, scroll) in scrolls {
        for (nation, flag) in [(2u16, elmorad), (1, karus)] {
            for novice in [false, true] {
                h.prepare(class_for(nation, job, novice), 70);
                {
                    let catalog = h.lobby.combat.as_ref().unwrap();
                    let (_, extension) = catalog
                        .item(scroll)
                        .unwrap_or_else(|| panic!("client catalog lacks scroll {scroll}"));
                    assert!(extension.is_some(), "scroll {scroll} lacks its extension");
                }
                let state = h
                    .walk(flag, 2)
                    .await
                    .unwrap_or_else(|e| panic!("flag {flag} nation {nation}: {e}"));
                let repeatable = REPEATABLE_QUESTS.contains(&flag);
                assert_eq!(
                    state,
                    if repeatable { 4 } else { 2 },
                    "flag {flag} nation {nation}"
                );
                assert_eq!(h.count(scroll), 1, "flag {flag} nation {nation} scroll");
                if !repeatable {
                    // Completed scroll quests cannot be walked again.
                    assert!(h.walk(flag, 2).await.is_err(), "flag {flag} repeated");
                    assert_eq!(h.count(scroll), 1);
                }
            }
        }
    }
}

/// 70-level class skill quests (flags 51-54) unlock the master skills: the
/// quest ends completed after the three scrolls are handed over.
#[tokio::test]
async fn level_70_class_skill_quests_complete_with_their_scrolls() {
    let Some(mut h) = harness().await else {
        return;
    };
    for (job, flag) in [(1u16, 51u16), (2, 52), (3, 53), (4, 54)] {
        for nation in [2u16, 1] {
            h.prepare(class_for(nation, job, false), 70);
            let state = h
                .walk(flag, 2)
                .await
                .unwrap_or_else(|e| panic!("flag {flag} nation {nation}: {e}"));
            assert_eq!(state, 2, "flag {flag} nation {nation}");
            assert_eq!(h.state(flag), 2);
        }
    }
}
