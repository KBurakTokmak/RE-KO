//! Scripts for helper rules whose reference Lua files were never supplied:
//! every rule must resolve to a tracked script or a generated one, and
//! representative events must run.
use super::*;

const FILES: [&str; 6] = [
    "18010_cabal.lua",
    "18017_Nusram.lua",
    "18018_Clasras.lua",
    "21611_delaga.lua",
    "25000_Prisia.lua",
    "27011_KC.lua",
];

fn template_rules() -> Vec<(String, u32, String)> {
    let text = std::fs::read_to_string("../../data/world-template.json").unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    v["payload"]["tables"]["world_reference_rules"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| matches!(r[0].as_str(), Some("QUEST_HELPER" | "ITEM_EXCHANGE")))
        .map(|r| {
            (
                r[0].as_str().unwrap().to_string(),
                r[1].as_u64().unwrap() as u32,
                r[2].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn load(db: &Connection) {
    for (table, id, data) in template_rules() {
        db.execute(
            "INSERT INTO world_reference_rules VALUES (?1,?2,?3)",
            params![table, id, data],
        )
        .unwrap();
    }
}

#[test]
fn every_helper_rule_of_the_six_files_finds_a_script() {
    let db = Connection::open_in_memory().unwrap();
    db.execute(
        "CREATE TABLE world_reference_rules(table_name TEXT,rule_id INTEGER,data TEXT)",
        [],
    )
    .unwrap();
    load(&db);
    let all = helpers(&db).unwrap();
    let dir = reko_common::quest_scripts_dir();
    for file in FILES {
        let rules: Vec<_> = all.iter().filter(|h| h.file == file).collect();
        assert!(!rules.is_empty(), "{file} has no rules");
        for h in rules {
            let context = Context {
                helper: h.id,
                file: h.file.clone(),
                ..Context::default()
            };
            let found = database_quest_script(&all, &context).is_some()
                || dir.join(script_file(&h.file)).is_file();
            assert!(found, "{file} helper {} has no script", h.id);
        }
    }
    let counts = |file: &str| all.iter().filter(|h| h.file == file).count();
    assert_eq!(
        [1, 37, 37, 1, 7, 1],
        FILES.map(counts),
        "rule counts changed"
    );
}

struct Fixture {
    lobby: Lobby,
    s: Session,
}

fn fixture(_nation: u8) -> Option<Fixture> {
    let (mut lobby, mut s) = crate::world_service_tests::setup()?;
    {
        let db = lobby.db.lock().unwrap();
        crate::population::tests::seed(&db);
        db.execute("UPDATE world_spawns SET monster=0,prototype=16079,name='Npc',x0=3200,x1=3200,z0=4000,z1=4000",[]).unwrap();
        load(&db);
    }
    lobby.merchants =
        crate::shops::load_population(&lobby.db.lock().unwrap(), &reko_common::game_dir()).ok()?;
    s.progress.level = 80;
    Some(Fixture { lobby, s })
}

impl Fixture {
    fn run(&mut self, prototype: u16, helper: u32, event: i32) -> Changes {
        self.lobby.merchants[0].prototype = prototype;
        let all = helpers(&self.lobby.db.lock().unwrap()).unwrap();
        let h = all.iter().find(|h| h.id == helper).unwrap();
        let context = Context {
            npc: self.lobby.merchants[0].id,
            helper,
            file: h.file.clone(),
            choices: [-1; 10],
        };
        let script = database_quest_script(&all, &context).unwrap_or_else(|| {
            std::fs::read(reko_common::quest_scripts_dir().join(script_file(&h.file))).unwrap()
        });
        // A menu reply needs the previous dialog; mark the context as one.
        let mut context = context;
        context.choices[0] = event;
        execute(
            &self.lobby,
            "test",
            &self.s,
            &self.lobby.merchants[0],
            context,
            (event, -1),
            &script,
        )
        .unwrap()
    }
    fn state(&self, quest: u16) -> u8 {
        self.lobby
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT COALESCE((SELECT state FROM character_quests WHERE account='test' AND slot=0 AND quest=?1),0)",
                [quest],
                |r| r.get(0),
            )
            .unwrap()
    }
    fn count(&self, item: u32) -> u32 {
        starter::inventory(&self.lobby.db.lock().unwrap(), "test", 0)
            .unwrap()
            .iter()
            .filter(|i| i.id == item)
            .map(|i| u32::from(i.count))
            .sum()
    }
    fn give(&self, item: u32, count: u16) {
        let db = self.lobby.db.lock().unwrap();
        let slot: u8 = (0..28u8)
            .find(|slot| {
                db.query_row(
                    "SELECT COUNT(*) FROM character_inventory WHERE account='test' AND slot=0 AND inventory_slot=?1",
                    [slot],
                    |r| r.get::<_, u32>(0),
                )
                .unwrap()
                    == 0
            })
            .unwrap();
        db.execute(
            "INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES ('test',0,?1,?2,0,?3)",
            params![slot, item, count],
        )
        .unwrap();
    }
}

#[test]
fn greeting_events_of_the_small_scripts_open_a_menu() {
    let Some(mut f) = fixture(1) else {
        return;
    };
    for (proto, helper, event) in [
        (18010, 5270, 100),
        (27011, 27011, 7011),
        (25000, 10031, 100),
        (18017, 9774, 240),
        (18018, 9791, 240),
        (21610, 4153, 240),
    ] {
        let changes = f.run(proto, helper, event);
        assert!(matches!(changes.packets[0][0], 0x55 | 0x64), "{proto}");
    }
}

#[test]
fn karus_letter_chain_swaps_items_between_both_npcs_and_pays_once() {
    let Some(mut f) = fixture(1) else {
        return;
    };
    // Klasras offers and accepts; the letter arrives with the quest.
    f.run(18018, 9853, 255);
    f.run(18018, 9853, 2541);
    assert_eq!(f.state(541), 1);
    assert_eq!(f.count(910170000), 1);
    // Delivering to Klasras himself changes nothing; Nusram swaps it.
    f.run(18017, 9808, 300);
    assert_eq!(f.state(541), 3);
    assert_eq!((f.count(910170000), f.count(910171000)), (0, 1));
    let before = starter::coins(&f.lobby.db.lock().unwrap(), "test", 0).unwrap();
    f.run(18018, 9826, 280);
    f.run(18018, 9826, 3541);
    assert_eq!(f.state(541), 2);
    assert_eq!(f.count(910171000), 0);
    let after = starter::coins(&f.lobby.db.lock().unwrap(), "test", 0).unwrap();
    assert_eq!(after, before + 20_000_000);
    // The follow-up is offered only after the letter quest is complete.
    f.run(18018, 9854, 2542);
    assert_eq!(f.state(542), 1);
}

#[test]
fn chocolate_exchange_runs_repeatably_and_waits_for_its_items_and_nation() {
    let Some(mut f) = fixture(1) else {
        return;
    };
    // The original client item table has no chocolate items, so the real
    // exchange cannot pay: the player is only told what is needed.
    f.give(300180000, 250);
    f.run(25000, 10035, 2147483002);
    assert_eq!(f.state(576), 0);
    assert_eq!(f.count(300180000), 250);
    // With payable items the same generated script pays and stays repeatable.
    f.lobby.db.lock().unwrap().execute(
        "UPDATE world_reference_rules SET data=?1 WHERE table_name='ITEM_EXCHANGE' AND rule_id=2323",
        [r#"{"bRandomFlag":"0","nOriginItemNum1":"110110001","nOriginItemCount1":"1","nExchangeItemNum1":"168110002","nExchangeItemCount1":"1"}"#],
    ).unwrap();
    for round in 1..=2 {
        f.give(110110001, 1);
        f.run(25000, 10035, 2147483002);
        assert_eq!(f.state(576), 4);
        assert_eq!(f.count(110110001), 0);
        assert_eq!(f.count(168110002), round);
    }
    // The El Morad scroll row is gated to its own nation.
    let all = helpers(&f.lobby.db.lock().unwrap()).unwrap();
    let script = |id| {
        String::from_utf8(
            database_quest_script(
                &all,
                &Context {
                    helper: id,
                    ..Context::default()
                },
            )
            .unwrap(),
        )
        .unwrap()
    };
    assert!(script(10034).contains("local nation=2"));
    assert!(script(10033).contains("local nation=1"));
}
