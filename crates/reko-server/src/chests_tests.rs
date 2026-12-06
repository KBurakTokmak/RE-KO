use super::*;
use crate::chests::{ABYSS, CHESTS, Chest, LOTTO, MOIRA};

/// First 1453 exchange row of each chest (Blue 410, Green 430, Red 2200): the
/// same five prizes with chest-specific weights out of 10000.
const PRIZES: [u32; 5] = [111110001, 205001001, 206001001, 111210001, 119101101];
const WEIGHTS: [[u32; 5]; 3] = [
    [1500, 1500, 2000, 2500, 2500],
    [2500, 2500, 2000, 2500, 500],
    [2500, 3000, 1500, 2900, 100],
];

#[test]
fn weighted_slot_matches_1453_chest_weights_exactly() {
    for weights in WEIGHTS {
        let mut counts = [0u32; 5];
        for roll in 0..10000 {
            counts[weighted_slot(weights, roll)] += 1;
        }
        assert_eq!(counts, weights);
    }
    // Red row 2216 lists a fifth prize with weight 0: never chosen.
    let red_2216 = [2600, 3000, 1500, 2900, 0];
    assert!((0..10000).all(|roll| weighted_slot(red_2216, roll) != 4));
    // Native fallback: rolls beyond a sub-100% table land on the first slot.
    assert_eq!(weighted_slot([1000, 0, 0, 0, 2000], 3000), 0);
    assert_eq!(weighted_slot([1000, 0, 0, 0, 2000], 2999), 4);
}

#[test]
fn seeded_rolls_follow_the_data_weights() {
    for weights in WEIGHTS {
        let mut seed = 0x5eed_1453;
        let mut counts = [0u32; 5];
        const DRAWS: u32 = 200_000;
        for _ in 0..DRAWS {
            counts[weighted_slot(weights, crate::loot::roll(&mut seed, 0, 9999))] += 1;
        }
        for (count, weight) in counts.into_iter().zip(weights) {
            let expected = f64::from(weight) * f64::from(DRAWS) / 10000.0;
            assert!(
                (f64::from(count) - expected).abs() <= expected * 0.05 + 50.0,
                "{counts:?} against {weights:?}"
            );
        }
    }
}

fn setup() -> Option<(Lobby, Session)> {
    let (mut l, s) = crate::world_service_tests::setup()?;
    {
        let db = l.db.lock().unwrap();
        crate::population::tests::seed(&db);
        db.execute(
            "UPDATE world_spawns SET monster=0,prototype=?1,name='[Operator] Moira',kind=29,x0=3200,x1=3200,z0=4000,z1=4000",
            [MOIRA],
        )
        .unwrap();
        for (id, flag, status, kind, event, exchange) in [
            (4040, 0, 0, 1, 240, 0),
            (4041, 402, 4, 2, 280, 410),
            (9857, 557, 4, 1, 500, 2200),
            (4133, 409, 4, 2, 300, 410),
            (4427, 448, 4, 2, 400, 2070),
        ] {
            db.execute(
                "INSERT INTO world_reference_rules VALUES('QUEST_HELPER',?1,?2)",
                params![
                    id,
                    serde_json::json!({"nIndex":id.to_string(),"bLevel":"1","bClass":"5","bNation":"3",
                        "bQuestType":kind.to_string(),"bZone":"21","sNpcId":MOIRA.to_string(),
                        "sEventDataIndex":flag.to_string(),"bEventStatus":status.to_string(),
                        "nEventTriggerIndex":event.to_string(),"nExchangeIndex":exchange.to_string(),
                        "nEventTalkIndex":"228","strLuaFilename":"16047_Moira.lua         "})
                    .to_string()
                ],
            )
            .unwrap();
        }
        // Abyss and Lotto rows use the 1453 weights 10/50/500/2000/7440.
        let abyss = [10, 50, 500, 2000, 7440];
        for (chest, weights) in CHESTS
            .iter()
            .zip(WEIGHTS)
            .chain([(&ABYSS, abyss), (&LOTTO, abyss)])
        {
            for row in chest.first..chest.first + chest.rows {
                let mut data = serde_json::json!({"nIndex":row.to_string(),"bRandomFlag":"101",
                    "nOriginItemNum1":chest.item.to_string(),"nOriginItemCount1":"1"});
                for (i, (item, weight)) in PRIZES.iter().zip(weights).enumerate() {
                    data[format!("nExchangeItemNum{}", i + 1)] = item.to_string().into();
                    data[format!("nExchangeItemCount{}", i + 1)] = weight.to_string().into();
                }
                db.execute(
                    "INSERT INTO world_reference_rules VALUES('ITEM_EXCHANGE',?1,?2)",
                    params![row, data.to_string()],
                )
                .unwrap();
            }
        }
    }
    l.merchants =
        crate::shops::load_population(&l.db.lock().unwrap(), &reko_common::game_dir()).unwrap();
    Some((l, s))
}

fn put(l: &Lobby, slot: usize, item: u32, count: u16) {
    l.db.lock()
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES('test',0,?1,?2,1,?3)",
            params![slot, item, count],
        )
        .unwrap();
}

fn run(l: &Lobby, s: &Session, helper: u32, event: i32) -> anyhow::Result<Changes> {
    let merchant = l.merchants.iter().find(|m| m.prototype == MOIRA).unwrap();
    execute(
        l,
        "test",
        s,
        merchant,
        Context {
            npc: merchant.id,
            helper,
            file: "16047_Moira.lua".into(),
            choices: [-1; 10],
        },
        (event, -1),
        &crate::chests::script("16047_Moira.lua").unwrap(),
    )
}

/// Talk ID of the dialog a result shows (`WIZ_SELECT_MSG` bytes 8..12).
fn talk(result: &Changes) -> i32 {
    let p = result.packets.iter().find(|p| p[0] == 0x55).unwrap();
    i32::from_le_bytes(p[8..12].try_into().unwrap())
}

fn bag(l: &Lobby) -> [starter::Item; 28] {
    starter::inventory(&l.db.lock().unwrap(), "test", 0).unwrap()
}

#[test]
fn each_chest_opens_once_into_one_weighted_prize() {
    let Some((l, s)) = setup() else {
        return;
    };
    for (chest, helper) in CHESTS.iter().zip([4041, 4041, 9857]) {
        put(&l, 0, chest.item, 2);
        let question = run(&l, &s, helper, chest.ask).unwrap();
        assert_eq!(talk(&question), chest.talk);
        assert!(question.context.choices.contains(&chest.confirm));
        let result = run(&l, &s, helper, chest.confirm).unwrap();
        let after = bag(&l);
        assert_eq!(after, result.bag, "result matches the committed save");
        assert_eq!(after[0].id, chest.item);
        assert_eq!(after[0].count, 1, "exactly one chest consumed");
        let prizes: Vec<_> = after[1..].iter().filter(|i| i.id != 0).collect();
        assert_eq!(prizes.len(), 1, "{prizes:?}");
        assert!(PRIZES.contains(&prizes[0].id));
        assert_eq!(prizes[0].count, 1);
        l.db.lock()
            .unwrap()
            .execute("DELETE FROM character_inventory", [])
            .unwrap();
    }
}

#[test]
fn blue_green_menu_offers_only_held_chests() {
    let Some((l, s)) = setup() else {
        return;
    };
    let [blue, green, _] = &CHESTS;
    let none = run(&l, &s, 4041, 280).unwrap();
    assert_eq!(talk(&none), 4032);
    put(&l, 0, green.item, 1);
    let only_green = run(&l, &s, 4041, 280).unwrap();
    assert_eq!(talk(&only_green), green.talk);
    assert!(only_green.context.choices.contains(&green.confirm));
    put(&l, 1, blue.item, 1);
    let both = run(&l, &s, 4041, 280).unwrap();
    assert_eq!(talk(&both), 4035);
    assert!(both.context.choices.contains(&blue.ask));
    assert!(both.context.choices.contains(&green.ask));
    let greeting = run(&l, &s, 4040, 240).unwrap();
    assert!(greeting.packets.iter().any(|p| p[..2] == [0x64, 7]));
}

#[test]
fn missing_chest_and_full_bag_refuse_without_changes() {
    let Some((l, s)) = setup() else {
        return;
    };
    for chest in &CHESTS {
        let refused = run(&l, &s, 9857, chest.confirm).unwrap();
        assert_eq!(talk(&refused), chest.missing);
        assert!(bag(&l).iter().all(|i| i.id == 0));
    }
    let red = &CHESTS[2];
    put(&l, 0, red.item, 1);
    for slot in 1..28 {
        put(&l, slot, CHESTS[1].item, 1);
    }
    let before = bag(&l);
    let refused = run(&l, &s, 9857, red.confirm).unwrap();
    assert_eq!(talk(&refused), 4645);
    assert_eq!(bag(&l), before, "the chest stays and nothing is granted");
    // A replayed RunExchange without a chest also fails closed.
    l.db.lock()
        .unwrap()
        .execute("DELETE FROM character_inventory", [])
        .unwrap();
    assert!(
        execute(
            &l,
            "test",
            &s,
            l.merchants.iter().find(|m| m.prototype == MOIRA).unwrap(),
            Context {
                file: "16047_Moira.lua".into(),
                ..Context::default()
            },
            (0, -1),
            b"RunExchange(UID,2200)",
        )
        .is_err()
    );
    assert!(bag(&l).iter().all(|i| i.id == 0));
}

/// A single-item trade (Abyss Gem or Lotto ticket) through its helper.
fn trade_one_item_for_one_prize(helper: u32, trade: &Chest) {
    let Some((l, s)) = setup() else {
        return;
    };
    // Missing item: the 1453 refusal talk, nothing changes.
    let missing = run(&l, &s, helper, trade.ask).unwrap();
    assert_eq!(talk(&missing), trade.missing);
    let refused = run(&l, &s, helper, trade.confirm).unwrap();
    assert_eq!(talk(&refused), trade.missing);
    assert!(bag(&l).iter().all(|i| i.id == 0));

    // Success: a type-2 question whose Yes leads to the confirmation event.
    put(&l, 0, trade.item, 3);
    let question = run(&l, &s, helper, trade.ask).unwrap();
    assert_eq!(talk(&question), trade.talk);
    let p = question.packets.iter().find(|p| p[0] == 0x55).unwrap();
    assert_eq!(p[3], 2, "type-2 choice so the client replies");
    assert!(question.context.choices.contains(&trade.confirm));
    let result = run(&l, &s, helper, trade.confirm).unwrap();
    let after = bag(&l);
    assert_eq!(after, result.bag);
    assert_eq!((after[0].id, after[0].count), (trade.item, 2));
    let prizes: Vec<_> = after[1..].iter().filter(|i| i.id != 0).collect();
    assert_eq!(prizes.len(), 1, "{prizes:?}");
    assert!(PRIZES.contains(&prizes[0].id));
    assert_eq!(prizes[0].count, 1);

    // Full bag: talk 4645, the item stays.
    for slot in 1..28 {
        put(&l, slot, CHESTS[1].item, 1);
    }
    let before = bag(&l);
    let full = run(&l, &s, helper, trade.confirm).unwrap();
    assert_eq!(talk(&full), 4645);
    assert_eq!(bag(&l), before);
}

#[test]
fn jewel_of_the_abyss_trades_one_gem_for_one_prize() {
    trade_one_item_for_one_prize(4133, &ABYSS);
}

#[test]
fn lottery_trades_one_ticket_for_one_prize() {
    trade_one_item_for_one_prize(4427, &LOTTO);
    // The lottery rolls exactly the twenty 1453 rows 2070-2089.
    let script = String::from_utf8(crate::chests::script("16047_Moira.lua").unwrap()).unwrap();
    assert!(script.contains("CheckExchange(UID,2089) then RunExchange(UID,2070+RollDice(UID,19))"));
}

#[test]
fn moira_talks_exist_in_the_1453_client() {
    let path = reko_common::game_dir().join("Data/Quest_Talk_us.tbl");
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };
    let talks = reko_assets::Table::from_encrypted_bytes(&bytes).unwrap();
    for c in CHESTS.iter().chain([&ABYSS, &LOTTO]) {
        for id in [c.talk, c.missing] {
            assert!(
                talks
                    .rows
                    .iter()
                    .any(|r| crate::combat::integer(r, 0) == id),
                "talk {id}"
            );
        }
    }
    assert!(
        talks
            .rows
            .iter()
            .any(|r| crate::combat::integer(r, 0) == 4645)
    );
}
