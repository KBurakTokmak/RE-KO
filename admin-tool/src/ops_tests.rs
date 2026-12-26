use super::*;

fn catalog() -> Option<ItemCatalog> {
    let game = reko_common::game_dir();
    game.join("Data/item_org_us.tbl")
        .exists()
        .then(|| ItemCatalog::load(&game).unwrap())
}

fn thresholds() -> BTreeMap<u8, u32> {
    (1..=80).map(|l| (l, 1000 + u32::from(l))).collect()
}

fn db() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.pragma_update(None, "foreign_keys", "ON").unwrap();
    reko_server::database::initialize(&db).unwrap();
    db
}

fn character(
    db: &Connection,
    account: &str,
    slot: u8,
    name: &str,
    race: u8,
    class: u16,
    level: u8,
) {
    db.execute(
        "INSERT OR IGNORE INTO lobby_accounts(name,nation) VALUES (?1,?2)",
        params![account, nation_of(race)],
    )
    .unwrap();
    db.execute(
        "INSERT INTO lobby_characters(account,slot,name,race,class,face,hair,stats) VALUES (?1,?2,?3,?4,?5,0,0,?6)",
        params![account, slot, name, race, class, vec![60u8, 60, 60, 60, 60]],
    )
    .unwrap();
    db.execute(
        "INSERT INTO character_progress(account,slot,level,points) VALUES (?1,?2,?3,zeroblob(9))",
        params![account, slot, level],
    )
    .unwrap();
}

fn request(op: &str, area: Area, index: usize) -> SlotRequest {
    SlotRequest {
        account: "alice".into(),
        slot: 0,
        op: op.into(),
        area,
        index,
        item: None,
        to: None,
        allow_ineligible: false,
    }
}

fn spec(id: u32) -> ItemSpec {
    ItemSpec {
        id,
        count: None,
        durability: None,
        flag: None,
    }
}

fn base() -> StatsRequest {
    StatsRequest {
        account: "alice".into(),
        slot: 0,
        ..Default::default()
    }
}

#[test]
fn search_filters_combine_and_sort() {
    let db = db();
    character(&db, "alice", 0, "Aria", 12, 208, 80);
    character(&db, "alice", 1, "Bram", 12, 202, 5);
    character(&db, "bob", 0, "Cora", 1, 106, 60);
    db.execute("INSERT INTO character_wallets VALUES ('bob',0,5000)", [])
        .unwrap();
    db.execute(
        "INSERT INTO clans(id,name,nation) VALUES (1,'Wolves',1)",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO clan_members VALUES ('bob',0,1,1)", [])
        .unwrap();
    db.execute(
        "INSERT INTO character_positions VALUES ('alice',0,21,1,1,0)",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO online_characters VALUES ('bob',0,1)", [])
        .unwrap();
    let names = |f: Filters| -> Vec<String> {
        search_characters(&db, &f)
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(names(Filters::default()), ["Aria", "Bram", "Cora"]);
    assert_eq!(
        names(Filters {
            name: "ar".into(),
            ..Default::default()
        }),
        ["Aria"]
    );
    assert_eq!(
        names(Filters {
            account: "bo".into(),
            ..Default::default()
        }),
        ["Cora"]
    );
    assert_eq!(
        names(Filters {
            nation: Some(2),
            ..Default::default()
        }),
        ["Aria", "Bram"]
    );
    assert_eq!(
        names(Filters {
            race: Some(1),
            ..Default::default()
        }),
        ["Cora"]
    );
    assert_eq!(
        names(Filters {
            class_family: Some(2),
            ..Default::default()
        }),
        ["Aria", "Bram"]
    );
    assert_eq!(
        names(Filters {
            class_stage: "master".into(),
            ..Default::default()
        }),
        ["Aria", "Cora"]
    );
    assert_eq!(
        names(Filters {
            class_stage: "novice".into(),
            ..Default::default()
        }),
        ["Bram"]
    );
    assert_eq!(
        names(Filters {
            level_min: Some(10),
            level_max: Some(70),
            ..Default::default()
        }),
        ["Cora"]
    );
    assert_eq!(
        names(Filters {
            clan: "wol".into(),
            ..Default::default()
        }),
        ["Cora"]
    );
    assert_eq!(
        names(Filters {
            zone: Some(21),
            ..Default::default()
        }),
        ["Aria"]
    );
    assert_eq!(
        names(Filters {
            online: "online".into(),
            ..Default::default()
        }),
        ["Cora"]
    );
    assert_eq!(
        names(Filters {
            online: "offline".into(),
            ..Default::default()
        }),
        ["Aria", "Bram"]
    );
    assert_eq!(
        names(Filters {
            noah_min: Some(1000),
            ..Default::default()
        }),
        ["Cora"]
    );
    assert!(
        names(Filters {
            np_min: Some(301),
            ..Default::default()
        })
        .is_empty()
    );
    assert_eq!(
        names(Filters {
            sort: "level".into(),
            desc: true,
            ..Default::default()
        }),
        ["Aria", "Cora", "Bram"]
    );
    // LIKE wildcards in the input are literal.
    assert!(
        names(Filters {
            name: "%".into(),
            ..Default::default()
        })
        .is_empty()
    );
}

#[test]
fn stat_edits_are_validated_and_applied_in_one_go() {
    let db = db();
    character(&db, "alice", 0, "Aria", 12, 208, 70);
    let t = thresholds();
    edit_stats(
        &db,
        &t,
        &StatsRequest {
            level: Some(75),
            experience: Some(500),
            noah: Some(123_456),
            loyalty: Some(999),
            stats: Some([70, 80, 90, 50, 40]),
            free_stat_points: Some(12),
            skill_points: Some([4, 10, 20, 30, 7]),
            ..base()
        },
    )
    .unwrap();
    let read = |sql: &str| -> i64 { db.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(read("SELECT level FROM character_progress"), 75);
    assert_eq!(read("SELECT coins FROM character_wallets"), 123_456);
    assert_eq!(read("SELECT loyalty FROM character_quest_rewards"), 999);
    assert_eq!(read("SELECT experience FROM character_quest_rewards"), 500);
    assert_eq!(read("SELECT remaining FROM character_stat_points"), 12);
    let stats: Vec<u8> = db
        .query_row("SELECT stats FROM lobby_characters", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stats, [70, 80, 90, 50, 40]);
    let points: Vec<u8> = db
        .query_row("SELECT points FROM character_progress", [], |r| r.get(0))
        .unwrap();
    assert_eq!(points, [4, 0, 0, 0, 0, 10, 20, 30, 7]);
    for bad in [
        StatsRequest {
            level: Some(81),
            ..base()
        },
        StatsRequest {
            experience: Some(5000),
            ..base()
        },
        StatsRequest {
            noah: Some(2_100_000_001),
            ..base()
        },
        StatsRequest {
            stats: Some([0, 1, 1, 1, 1]),
            ..base()
        },
        StatsRequest {
            stats: Some([256, 1, 1, 1, 1]),
            ..base()
        },
        StatsRequest {
            skill_points: Some([0, 0, 0, 0, 20]),
            level: Some(70),
            ..base()
        },
        StatsRequest {
            free_stat_points: Some(70_000),
            ..base()
        },
        StatsRequest {
            hp: Some(5),
            ..base()
        },
        StatsRequest {
            level: Some(60),
            ..base()
        },
    ] {
        assert!(edit_stats(&db, &t, &bad).is_err(), "{bad:?}");
    }
    assert_eq!(
        read("SELECT level FROM character_progress"),
        75,
        "a refused edit changes nothing"
    );
    character(&db, "alice", 1, "Bram", 12, 202, 30);
    let novice = StatsRequest {
        slot: 1,
        skill_points: Some([0, 5, 0, 0, 0]),
        ..base()
    };
    assert!(
        edit_stats(&db, &t, &novice).is_err(),
        "novices have no skill trees"
    );
}

#[test]
fn home_town_moves_to_the_nation_start() {
    let db = db();
    character(&db, "alice", 0, "Aria", 12, 208, 70);
    assert!(
        edit_stats(
            &db,
            &thresholds(),
            &StatsRequest {
                home: true,
                ..base()
            }
        )
        .is_err()
    );
    db.execute(
        "INSERT INTO world_town_starts VALUES (2,219,1859,1595,412,0,0,'t')",
        [],
    )
    .unwrap();
    edit_stats(
        &db,
        &thresholds(),
        &StatsRequest {
            home: true,
            ..base()
        },
    )
    .unwrap();
    let pos: (i64, i64, i64) = db
        .query_row("SELECT zone,x,z FROM character_positions", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!(pos, (2, 15950, 4120));
}

#[test]
fn online_characters_refuse_edits_but_not_password_changes() {
    let db = db();
    character(&db, "alice", 0, "Aria", 12, 208, 70);
    db.execute("INSERT INTO online_characters VALUES ('alice',0,1)", [])
        .unwrap();
    let t = thresholds();
    let err = edit_stats(
        &db,
        &t,
        &StatsRequest {
            noah: Some(1),
            ..base()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("online"), "{err}");
    assert!(
        set_bank(&db, "alice", 5)
            .unwrap_err()
            .to_string()
            .contains("online")
    );
    set_password(&db, "alice", "Newpass1").unwrap();
    assert!(!reset_seal_password(&db, "alice").unwrap());
    clear_online(&db, "alice").unwrap();
    edit_stats(
        &db,
        &t,
        &StatsRequest {
            noah: Some(1),
            ..base()
        },
    )
    .unwrap();
    set_bank(&db, "alice", 5).unwrap();
}

#[test]
fn admin_password_logs_in_like_a_normal_one() {
    let db = db();
    character(&db, "Alice", 0, "Aria", 12, 208, 70);
    set_password(&db, "alice", "Hunter22").unwrap();
    let hash: String = db
        .query_row(
            "SELECT password_hash FROM account_passwords WHERE account='ALICE'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(hash.starts_with("$argon2id$"));
    assert!(reko_server::admin_api::verify_password(&hash, b"Hunter22").unwrap());
    assert!(!reko_server::admin_api::verify_password(&hash, b"hunter22").unwrap());
    set_password(&db, "ALICE", "Second1").unwrap();
    let rows: i64 = db
        .query_row("SELECT count(*) FROM account_passwords", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1, "the account's row is replaced, not duplicated");
    assert!(set_password(&db, "alice", "").is_err());
    assert!(set_password(&db, "nobody", "x").is_err());
    db.execute(
        "INSERT INTO account_seal_passwords VALUES ('Alice','x')",
        [],
    )
    .unwrap();
    assert!(reset_seal_password(&db, "alice").unwrap());
}

#[test]
fn ban_and_unban_round_trip() {
    let db = db();
    character(&db, "alice", 0, "Aria", 12, 208, 70);
    set_ban(&db, "alice", true, "testing", Some(2)).unwrap();
    assert_eq!(
        account_json(&db, "alice").unwrap()["ban"]["reason"],
        "testing"
    );
    set_ban(&db, "alice", false, "", None).unwrap();
    assert!(account_json(&db, "alice").unwrap()["ban"].is_null());
}

#[test]
fn slot_edits_validate_items_counts_durability_and_placement() {
    let Some(catalog) = catalog() else { return };
    let db = db();
    character(&db, "alice", 0, "Aria", 12, 208, 80);
    db.execute("UPDATE lobby_characters SET stats=x'FFFFFFFFFF'", [])
        .unwrap();
    let set = |area, index, item: ItemSpec, over: bool| {
        let mut r = request("set", area, index);
        r.item = Some(item);
        r.allow_ineligible = over;
        slot_op(&db, &catalog, &r)
    };
    assert!(set(Area::Bag, 0, spec(1), false).is_err(), "unknown item");
    assert!(
        set(
            Area::Bag,
            0,
            ItemSpec {
                count: Some(2),
                ..spec(110110001)
            },
            false
        )
        .is_err()
    );
    assert!(
        set(
            Area::Bag,
            0,
            ItemSpec {
                durability: Some(0),
                ..spec(110110001)
            },
            false
        )
        .is_err()
    );
    assert!(
        set(
            Area::Bag,
            0,
            ItemSpec {
                durability: Some(60000),
                ..spec(110110001)
            },
            false
        )
        .is_err()
    );
    assert!(
        set(
            Area::Bag,
            0,
            ItemSpec {
                flag: Some(3),
                ..spec(110110001)
            },
            false
        )
        .is_err()
    );
    assert!(set(Area::Bag, 28, spec(110110001), false).is_err());
    set(Area::Bag, 0, spec(110110001), false).unwrap();
    let max = catalog.max_durability(110110001).unwrap();
    assert_eq!(
        read_area(&db, "alice", 0, Area::Bag).unwrap()[0]
            .unwrap()
            .durability,
        max
    );
    assert!(
        set(Area::Equip, 1, spec(110110001), true).is_err(),
        "a dagger is not a helmet"
    );
    set(Area::Equip, 6, spec(110110001), false).unwrap();
    // Variant change plus the sealed flag keep the slot.
    set(
        Area::Equip,
        6,
        ItemSpec {
            flag: Some(4),
            ..spec(110110005)
        },
        false,
    )
    .unwrap();
    let held = read_area(&db, "alice", 0, Area::Equip).unwrap()[6].unwrap();
    assert_eq!((held.id, held.flag), (110110005, FLAG_SEALED));
    let mut mv = request("move", Area::Bag, 0);
    mv.to = Some(Place {
        area: Area::Equip,
        index: 6,
    });
    assert!(
        slot_op(&db, &catalog, &mv).is_err(),
        "occupied destination needs swap"
    );
    mv.op = "swap".into();
    slot_op(&db, &catalog, &mv).unwrap();
    assert_eq!(
        read_area(&db, "alice", 0, Area::Bag).unwrap()[0]
            .unwrap()
            .id,
        110110005
    );
    assert_eq!(
        read_area(&db, "alice", 0, Area::Equip).unwrap()[6]
            .unwrap()
            .id,
        110110001
    );
    // Moving into the account-wide inn.
    let mut to_inn = request("move", Area::Bag, 0);
    to_inn.to = Some(Place {
        area: Area::Inn,
        index: 191,
    });
    slot_op(&db, &catalog, &to_inn).unwrap();
    assert!(read_area(&db, "alice", 0, Area::Bag).unwrap()[0].is_none());
    assert_eq!(read_area(&db, "bob", 0, Area::Inn).unwrap()[191], None);
    assert_eq!(
        read_area(&db, "alice", 0, Area::Inn).unwrap()[191]
            .unwrap()
            .id,
        110110005
    );
    // The source is empty now.
    assert!(slot_op(&db, &catalog, &to_inn).is_err());
    slot_op(&db, &catalog, &request("clear", Area::Inn, 191)).unwrap();
    assert!(read_area(&db, "alice", 0, Area::Inn).unwrap()[191].is_none());
    db.execute("INSERT INTO online_characters VALUES ('alice',0,1)", [])
        .unwrap();
    assert!(slot_op(&db, &catalog, &request("clear", Area::Equip, 6)).is_err());
    assert!(
        slot_op(&db, &catalog, &request("clear", Area::Inn, 0)).is_err(),
        "the inn is account wide"
    );
}

#[test]
fn stacks_two_handers_and_eligibility_overrides() {
    let Some(catalog) = catalog() else { return };
    let db = db();
    character(&db, "alice", 0, "Aria", 12, 208, 80);
    db.execute("UPDATE lobby_characters SET stats=x'FFFFFFFFFF'", [])
        .unwrap();
    let stack = catalog
        .bases()
        .into_iter()
        .find(|b| b.stackable && b.kind == 120)
        .expect("an arrow item");
    let variant = catalog.variants(stack.base_id)[0].id;
    let mut r = request("set", Area::Bag, 3);
    r.item = Some(ItemSpec {
        count: Some(9999),
        ..spec(variant)
    });
    slot_op(&db, &catalog, &r).unwrap();
    r.item = Some(ItemSpec {
        count: Some(10000),
        ..spec(variant)
    });
    assert!(slot_op(&db, &catalog, &r).is_err());
    r.index = 4;
    r.item = Some(ItemSpec {
        count: Some(5),
        ..spec(variant)
    });
    slot_op(&db, &catalog, &r).unwrap();
    let mut mv = request("move", Area::Bag, 4);
    mv.to = Some(Place {
        area: Area::Bag,
        index: 3,
    });
    assert!(
        slot_op(&db, &catalog, &mv).is_err(),
        "9999 + 5 exceeds the limit"
    );
    let two = catalog
        .bases()
        .into_iter()
        .find(|b| b.kind == 22 && b.class == 1)
        .map(|b| catalog.variants(b.base_id).last().unwrap().id);
    if let Some(id) = two {
        let mut put = request("set", Area::Equip, 6);
        put.item = Some(spec(id));
        let err = slot_op(&db, &catalog, &put).unwrap_err().to_string();
        assert!(err.contains("not usable"), "{err}");
        put.allow_ineligible = true;
        assert_eq!(slot_op(&db, &catalog, &put).unwrap().len(), 1);
        let mut left = request("set", Area::Equip, 8);
        left.item = Some(spec(110110001));
        left.allow_ineligible = true;
        assert!(
            slot_op(&db, &catalog, &left)
                .unwrap_err()
                .to_string()
                .contains("two-handed")
        );
    }
}

#[test]
fn opening_validates_and_the_first_write_makes_one_backup() {
    let dir = std::env::temp_dir().join(format!("reko-admin-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let junk = dir.join("junk.db");
    Connection::open(&junk)
        .unwrap()
        .execute_batch("CREATE TABLE x(a)")
        .unwrap();
    let err = open_save(&junk, &dir).err().expect("refused").to_string();
    assert!(err.contains("Not a RE-KO save"), "{err}");
    assert!(open_save(&dir.join("missing.db"), &dir).is_err());
    let real = dir.join("save.db");
    {
        let conn = Connection::open(&real).unwrap();
        reko_server::database::initialize(&conn).unwrap();
        character(&conn, "alice", 0, "Aria", 12, 208, 10);
    }
    let mut save = open_save(&real, &dir).unwrap();
    assert!(save.backup_path().is_none());
    save.write(|c| set_bank(c, "alice", 77)).unwrap();
    let backup = save.backup_path().unwrap().to_path_buf();
    save.write(|c| set_bank(c, "alice", 78)).unwrap();
    assert_eq!(
        save.backup_path().unwrap(),
        backup,
        "one backup per session"
    );
    let old = Connection::open(&backup).unwrap();
    let rows: i64 = old
        .query_row("SELECT count(*) FROM account_bank", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0, "the backup predates the first edit");
    let failing: Result<()> = save.write(|c| {
        set_bank(c, "alice", 99)?;
        bail!("boom")
    });
    assert!(failing.is_err());
    let bank: i64 = save
        .conn
        .query_row("SELECT coins FROM account_bank", [], |r| r.get(0))
        .unwrap();
    assert_eq!(bank, 78, "a failed edit rolls back");
    drop((save, old));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stale_online_marks_are_ignored_while_no_server_runs() {
    let db = db();
    character(&db, "alice", 0, "Aria", 12, 208, 70);
    db.execute("INSERT INTO online_characters VALUES ('alice',0,1)", [])
        .unwrap();
    set_server_running(false);
    assert!(refuse_if_online(&db, "alice", Some(0)).is_ok());
    assert_eq!(online_since(&db, "alice", None).unwrap(), None);
    assert_eq!(marked_since(&db, "alice", None).unwrap(), Some(1));
    set_server_running(true);
    assert!(refuse_if_online(&db, "alice", Some(0)).is_err());
}

#[test]
fn passwords_are_printable_ascii() {
    let db = db();
    character(&db, "alice", 0, "Aria", 12, 208, 70);
    set_password(&db, "alice", "Pass word~1").unwrap();
    for bad in ["caf\u{e9}", "tab\t", "", &"a".repeat(17), "\u{20ac}uro"] {
        assert!(set_password(&db, "alice", bad).is_err(), "{bad:?}");
    }
}

#[test]
fn noah_and_quest_markers_cannot_be_placed() {
    let Some(catalog) = catalog() else { return };
    for id in [900_000_000, 900_001_000, 900_005_000, 900_011_000] {
        assert!(build_slot(&catalog, spec(id)).is_err(), "{id}");
    }
    assert!(build_slot(&catalog, spec(110_110_001)).is_ok());
    // Quest and event accessories have ids above them.
    for id in [910_155_113, 910_157_137, 910_160_118] {
        assert!(build_slot(&catalog, spec(id)).is_ok(), "{id}");
    }
}

#[test]
fn skill_points_follow_the_level_budget_and_adjust_resets_free_points() {
    let db = db();
    character(&db, "alice", 0, "Aria", 12, 208, 70);
    let t = thresholds();
    // Level 70 allows (70 - 9) * 2 = 122 skill points in total.
    let ok = StatsRequest {
        skill_points: Some([2, 40, 40, 40, 0]),
        ..base()
    };
    edit_stats(&db, &t, &ok).unwrap();
    let too_many = StatsRequest {
        skill_points: Some([3, 40, 40, 40, 0]),
        ..base()
    };
    assert!(edit_stats(&db, &t, &too_many).is_err());
    // Adjust: free skill points = budget - spent, free stat points = budget - added.
    let adjust = StatsRequest {
        adjust_points: true,
        base_stats: Some([50, 50, 50, 50, 50]),
        ..base()
    };
    edit_stats(&db, &t, &adjust).unwrap();
    let points: Vec<u8> = db
        .query_row("SELECT points FROM character_progress", [], |r| r.get(0))
        .unwrap();
    assert_eq!(points[0], 2);
    let free: i64 = db
        .query_row("SELECT remaining FROM character_stat_points", [], |r| {
            r.get(0)
        })
        .unwrap();
    // Stats are 5 x 60 on 5 x 50 base: 50 added points.
    assert_eq!(
        free,
        i64::from(reko_server::admin_api::stat_budget(70)) - 50
    );
    // Without the creation stats the adjust is refused and changes nothing.
    let unknown = StatsRequest {
        adjust_points: true,
        level: Some(80),
        ..base()
    };
    assert!(edit_stats(&db, &t, &unknown).is_err());
    let level: i64 = db
        .query_row("SELECT level FROM character_progress", [], |r| r.get(0))
        .unwrap();
    assert_eq!(level, 70);
    let raised = StatsRequest {
        adjust_points: true,
        level: Some(80),
        base_stats: Some([50, 50, 50, 50, 50]),
        ..base()
    };
    edit_stats(&db, &t, &raised).unwrap();
    let points: Vec<u8> = db
        .query_row("SELECT points FROM character_progress", [], |r| r.get(0))
        .unwrap();
    assert_eq!(points[0], 142 - 120);
    let skills = skills_json(&db, None, "alice", 0).unwrap();
    assert_eq!(skills["budget"], 142);
    assert_eq!(skills["spent"], 120);
    assert!(skills["learned"].is_null());
}

#[test]
fn delevelled_characters_keep_their_points_editable() {
    let db = db();
    character(&db, "alice", 0, "Aria", 12, 208, 59);
    // Death XP loss from level 60 keeps all 102 points; level 59 allows 100.
    db.execute(
        "UPDATE character_progress SET points=?1",
        params![vec![2u8, 0, 0, 0, 0, 50, 50, 0, 0]],
    )
    .unwrap();
    let t = thresholds();
    // Unrelated edits and point moves that do not raise the total still save.
    edit_stats(
        &db,
        &t,
        &StatsRequest {
            noah: Some(5),
            ..base()
        },
    )
    .unwrap();
    let moved = StatsRequest {
        skill_points: Some([0, 51, 51, 0, 0]),
        ..base()
    };
    edit_stats(&db, &t, &moved).unwrap();
    let raised = StatsRequest {
        skill_points: Some([1, 51, 51, 0, 0]),
        ..base()
    };
    assert!(edit_stats(&db, &t, &raised).is_err());
}

#[test]
fn admin_rights_are_granted_and_revoked_per_character_only_while_offline() {
    let db = db();
    character(&db, "alice", 0, "Aria", 12, 208, 70);
    character(&db, "alice", 1, "Bria", 12, 208, 10);
    assert!(!is_admin(&db, "alice", 0).unwrap());
    // Account names match the server's case-insensitive accounts.
    set_admin(&db, "ALICE", 0, true).unwrap();
    assert!(is_admin(&db, "alice", 0).unwrap());
    assert!(!is_admin(&db, "alice", 1).unwrap(), "other slots untouched");
    let stored: (String, i64) = db
        .query_row(
            "SELECT account,is_admin FROM character_privileges WHERE slot=0",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(stored, ("alice".to_string(), 1), "canonical account name");
    let account = account_json(&db, "alice").unwrap();
    assert_eq!(account["characters"][0]["admin"], true);
    assert_eq!(account["characters"][1]["admin"], false);
    // Repeating a grant is harmless; revoking keeps the character.
    set_admin(&db, "alice", 0, true).unwrap();
    set_admin(&db, "alice", 0, false).unwrap();
    assert!(!is_admin(&db, "alice", 0).unwrap());
    assert!(
        set_admin(&db, "alice", 5, true).is_err(),
        "no such character"
    );
    db.execute("INSERT INTO online_characters VALUES ('alice',1,1)", [])
        .unwrap();
    let err = set_admin(&db, "alice", 1, true).unwrap_err().to_string();
    assert!(err.contains("online"), "{err}");
    assert!(!is_admin(&db, "alice", 1).unwrap());
}
