"""Save migration/bootstrap safety without proprietary fixtures or player data."""
from contextlib import closing
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch

import database_manager as manager


def schema(path):
    with closing(sqlite3.connect(path)) as db, db:
        for name in manager.TABLES:
            if name == "world_reference_rules":
                db.execute("CREATE TABLE world_reference_rules(table_name TEXT,rule_id INTEGER,data TEXT,PRIMARY KEY(table_name,rule_id))")
            elif name == "world_town_starts":
                db.execute("CREATE TABLE world_town_starts(zone INTEGER PRIMARY KEY)")
            else:
                db.execute(f'CREATE TABLE "{name}"(id INTEGER PRIMARY KEY)')
        db.execute("CREATE TABLE lobby_accounts(name TEXT PRIMARY KEY,password TEXT)")
        db.execute("PRAGMA user_version=1")


def world(path):
    schema(path)
    with manager.connect(path) as db:
        for category in ("LEVEL_UP", "K_OBJECTPOS", "HISTORICAL_WARP", "QUEST_HELPER", "ITEM_UPGRADE", "MONSTER_TEMPLATE"):
            for key in range(80 if category == "LEVEL_UP" else 1):
                db.execute("INSERT INTO world_reference_rules VALUES(?,?,?)", (category, key, "{}"))
        for name in ("world_spawns", "world_monster_ai", "world_monster_loot"):
            db.execute(f'INSERT INTO "{name}" VALUES(1)')
        db.execute("INSERT INTO world_town_starts VALUES(21)")
        db.execute("INSERT INTO world_town_starts VALUES(32)")
        for key in manager.DELOS_IDS:
            nation = 1 if key // 10 in (301, 303) else 2 if key // 10 in (302, 304) else 0
            row = dict(id=key, nation=nation, zone=32 if key == 3055 else 21)
            db.execute("INSERT INTO world_reference_rules VALUES('HISTORICAL_WARP',?,?)", (3000000 + key, json.dumps(row)))
            db.execute("INSERT INTO world_reference_rules VALUES('K_OBJECTPOS',?,?)", (3000000 + key, json.dumps(dict(Type=5, ControlNpcID=key // 10, Belong=nation))))


class DatabaseTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.save = self.root / "reko.db"
        world(self.save)
        (self.root / "logs").mkdir()
        (self.root / "logs/reference-coefficients.csv").write_text("class,hp\n101,1\n", encoding="utf-8")
        self.root_patch = patch.object(manager, "ROOT", self.root)
        self.shipped = manager.MIGRATIONS
        migration_patch = patch.object(manager, 'MIGRATIONS', ((manager.REVISION, manager.delos),))
        migration_patch.start()
        self.addCleanup(migration_patch.stop)
        self.root_patch.start()
        self.addCleanup(self.root_patch.stop)
        self.template = self.root / "local-data/world-template.json"

    def test_update_preserves_players_and_is_idempotent(self):
        with manager.connect(self.save) as db:
            db.execute("INSERT INTO lobby_accounts VALUES('private','secret')")
        backup = manager.prepare(self.save, self.template, Path("server"))
        with manager.connect(self.save, True) as db:
            self.assertEqual(db.execute("SELECT * FROM lobby_accounts").fetchall(), [("private", "secret")])
            self.assertEqual(db.execute("SELECT count(*) FROM reko_content_migrations").fetchone()[0], 1)
            manager.migrate_content(db)
        self.assertTrue(backup.is_file())
        self.assertEqual(manager.status(self.save), [])

    def test_missing_world_rolls_back_without_replacing_save(self):
        with manager.connect(self.save) as db:
            db.execute("DELETE FROM world_reference_rules WHERE table_name='HISTORICAL_WARP' AND rule_id=3003014")
        before = self.save.read_bytes()
        with self.assertRaisesRegex(ValueError, "Delos migration needs"):
            manager.prepare(self.save, self.template, Path("server"))
        self.assertEqual(self.save.read_bytes(), before)
        self.assertFalse(list(self.root.glob(".reko-update-*")))

    def test_existing_save_can_take_only_missing_routes_from_shared_template(self):
        manager.export_template(self.save, self.template)
        coefficients = self.root / "logs/reference-coefficients.csv"
        coefficients.unlink()
        with manager.connect(self.save) as db:
            db.execute("INSERT INTO lobby_accounts VALUES('private','secret')")
            db.execute("DELETE FROM world_reference_rules WHERE table_name='HISTORICAL_WARP' AND rule_id=3003014")
        manager.prepare(self.save, self.template, Path("server"))
        self.assertEqual(coefficients.read_text(encoding="utf-8"), "class,hp\n101,1\n")
        with manager.connect(self.save, True) as db:
            self.assertEqual(db.execute("SELECT password FROM lobby_accounts").fetchone()[0], "secret")
            self.assertEqual(db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='HISTORICAL_WARP' AND rule_id=3003014").fetchone()[0], 1)

    def test_template_creation_and_explicit_reset_have_no_player_records(self):
        with manager.connect(self.save) as db:
            db.execute("INSERT INTO lobby_accounts VALUES('private','secret')")
        manager.export_template(self.save, self.template)
        self.assertNotIn("secret", self.template.read_text())
        self.assertNotIn("lobby_accounts", self.template.read_text())
        target = self.root / "friend.db"
        manager.prepare(target, self.template, Path("server"))
        with manager.connect(target, True) as db:
            self.assertEqual(db.execute("SELECT count(*) FROM lobby_accounts").fetchone()[0], 0)
        backup = manager.prepare(self.save, self.template, Path("server"), reset=True)
        with manager.connect(backup, True) as db:
            self.assertEqual(db.execute("SELECT password FROM lobby_accounts").fetchone()[0], "secret")
        with manager.connect(self.save, True) as db:
            self.assertEqual(db.execute("SELECT count(*) FROM lobby_accounts").fetchone()[0], 0)

    def test_future_schema_and_tampered_template_are_rejected(self):
        with manager.connect(self.save) as db:
            db.execute("PRAGMA user_version=2")
        with self.assertRaisesRegex(ValueError, "newer"):
            manager.prepare(self.save, self.template, Path("server"))
        with manager.connect(self.save) as db:
            db.execute("PRAGMA user_version=1")
        manager.export_template(self.save, self.template)
        bundle = json.loads(self.template.read_text())
        bundle["payload"]["tables"]["account_passwords"] = {}
        bundle["sha256"] = manager.digest(bundle["payload"])
        self.template.write_text(json.dumps(bundle))
        target = self.root / "friend.db"
        with self.assertRaisesRegex(ValueError, "unexpected tables"):
            manager.prepare(target, self.template, Path("server"))
        self.assertFalse(target.exists())

    def test_later_migration_failure_never_publishes_earlier_staged_changes(self):
        before = self.save.read_bytes()
        def fail(db, template):
            db.execute("DELETE FROM lobby_accounts")
            raise ValueError("missing later input")
        with patch.object(manager, 'MIGRATIONS', ((manager.REVISION, manager.delos), ('002-failure', fail))):
            with self.assertRaisesRegex(ValueError, "missing later input"):
                manager.prepare(self.save, self.template, Path("server"))
        self.assertEqual(self.save.read_bytes(), before)

    def test_unknown_content_revision_is_rejected_before_updates(self):
        with manager.connect(self.save) as db:
            db.execute("CREATE TABLE reko_content_migrations(revision TEXT PRIMARY KEY,applied_at TEXT)")
            db.execute("INSERT INTO reko_content_migrations VALUES('999-future','test')")
        with self.assertRaisesRegex(ValueError, "Unknown content migrations"):
            manager.status(self.save)

    def test_potion_defaults_are_absolute_idempotent_and_preserve_personal_data(self):
        with manager.connect(self.save) as db:
            db.execute("INSERT INTO lobby_accounts VALUES('private','secret')")
            manager.potion_balance(db,None)
            first=db.execute("SELECT rule_id,data FROM world_reference_rules WHERE table_name='ITEM_ECONOMY' ORDER BY rule_id").fetchall()
            manager.potion_balance(db,None)
            self.assertEqual(first,db.execute("SELECT rule_id,data FROM world_reference_rules WHERE table_name='ITEM_ECONOMY' ORDER BY rule_id").fetchall())
            self.assertEqual(len(first),11)
            by_id={key:json.loads(value) for key,value in first}
            self.assertEqual(by_id[389020000],dict(price=11250,weight=15))
            self.assertEqual(by_id[800015000],dict(price=1000,weight=1))
            self.assertEqual(db.execute("SELECT password FROM lobby_accounts").fetchone()[0],'secret')
        with manager.connect(self.save) as db:
            db.execute("UPDATE world_reference_rules SET data='{\"price\":1,\"weight\":1}' WHERE table_name='ITEM_ECONOMY' AND rule_id=389020000")
        with self.assertRaisesRegex(ValueError,'different local economy'):
            with manager.connect(self.save) as db:
                manager.potion_balance(db,None)

    def test_skill_type1_rules_are_idempotent_and_refuse_conflicts(self):
        rows = [dict(iNum=100000 + key, AddDamage=key, Name="synthetic") for key in range(200)]
        (self.root / "logs/reference1453").mkdir(parents=True)
        (self.root / "logs/reference1453/MAGIC_TYPE1.json").write_text(json.dumps(rows), encoding="utf-8")
        with manager.connect(self.save) as db:
            db.execute("INSERT INTO lobby_accounts VALUES('private','secret')")
            manager.skill_type1_damage(db, None)
            first = db.execute("SELECT rule_id,data FROM world_reference_rules WHERE table_name='MAGIC_TYPE1' ORDER BY rule_id").fetchall()
            manager.skill_type1_damage(db, None)
            self.assertEqual(first, db.execute("SELECT rule_id,data FROM world_reference_rules WHERE table_name='MAGIC_TYPE1' ORDER BY rule_id").fetchall())
            self.assertEqual(len(first), 200)
            self.assertEqual(json.loads(first[42][1])["AddDamage"], 42)
            self.assertEqual(db.execute("SELECT password FROM lobby_accounts").fetchone()[0], 'secret')
            db.execute("UPDATE world_reference_rules SET data='{\"AddDamage\":9}' WHERE table_name='MAGIC_TYPE1' AND rule_id=100001")
        with self.assertRaisesRegex(ValueError, 'Skill Type1 customization'):
            with manager.connect(self.save) as db:
                manager.skill_type1_damage(db, None)
        (self.root / "logs/reference1453/MAGIC_TYPE1.json").unlink()
        with self.assertRaisesRegex(ValueError, 'original inputs or an updated world template'):
            with manager.connect(self.save) as db:
                db.execute("DELETE FROM world_reference_rules WHERE table_name='MAGIC_TYPE1'")
                manager.skill_type1_damage(db, None)

    def test_missing_optional_accessory_recipes_do_not_block_later_migrations(self):
        with manager.connect(self.save) as db:
            manager.accessory_compound(db, None)
            self.assertEqual(db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='ACCESSORY_UPGRADE'").fetchone()[0], 0)

    def test_quest_corrections_fix_lich_target_reopen_repeatables_and_refuse_conflicts(self):
        with manager.connect(self.save) as db:
            db.execute("CREATE TABLE character_quests(account TEXT,slot INTEGER,quest INTEGER,state INTEGER)")
            db.executemany("INSERT INTO character_quests VALUES('a',0,?,?)", [(118, 2), (51, 2), (316, 1)])
            row = dict(sQuestNum='883', sNum1a='4501', sNum1b='1551', sCount1='10')
            db.execute("INSERT INTO world_reference_rules VALUES('QUEST_MONSTER',883,?)", (json.dumps(row),))
            for _ in range(2):
                manager.quest_corrections(db, None)
            data = json.loads(db.execute("SELECT data FROM world_reference_rules WHERE rule_id=883").fetchone()[0])
            self.assertEqual((data['sNum1a'], data['sNum1b'], data['sCount1']), ('4501', '4551', '10'))
            states = dict(db.execute("SELECT quest,state FROM character_quests"))
            self.assertEqual(states, {118: 4, 51: 2, 316: 1})
            data['sNum1b'] = '9999'
            db.execute("UPDATE world_reference_rules SET data=? WHERE rule_id=883", (json.dumps(data),))
            with self.assertRaises(ValueError):
                manager.quest_corrections(db, None)

    def test_quest_content_adds_lich_and_quest_drops_once_and_refuses_conflicts(self):
        with closing(sqlite3.connect(':memory:')) as db:
            db.executescript("""
                CREATE TABLE world_reference_rules(table_name TEXT,rule_id INTEGER,data TEXT,PRIMARY KEY(table_name,rule_id));
                CREATE TABLE world_monster_loot(prototype INTEGER PRIMARY KEY,coins INTEGER,drop_id INTEGER);
                CREATE TABLE world_town_starts(zone INTEGER PRIMARY KEY);
                CREATE TABLE world_spawns(id INTEGER PRIMARY KEY CHECK(id BETWEEN 12000 AND 32767),source TEXT,source_row INTEGER,
                    ordinal INTEGER,monster INTEGER,zone INTEGER,prototype INTEGER,appearance INTEGER,name TEXT,kind INTEGER,
                    selling_group INTEGER,nation INTEGER,level INTEGER,size INTEGER,weapon1 INTEGER,weapon2 INTEGER,direction INTEGER,
                    x0 INTEGER,z0 INTEGER,x1 INTEGER,z1 INTEGER,hp INTEGER,armor INTEGER,fire_r INTEGER,cold_r INTEGER,
                    lightning_r INTEGER,magic_r INTEGER,disease_r INTEGER,poison_r INTEGER,respawn_ms INTEGER,regen_type INTEGER,
                    move_type INTEGER,path TEXT,UNIQUE(source,source_row,ordinal));
                CREATE TABLE world_spawn_conditions(entity_id INTEGER PRIMARY KEY,enabled INTEGER,reason TEXT,dungeon INTEGER,special INTEGER,trap INTEGER);
                CREATE TABLE world_drop_rules(drop_id INTEGER,slot INTEGER,item INTEGER,chance INTEGER,PRIMARY KEY(drop_id,slot));
                INSERT INTO world_monster_loot VALUES(4501,1365,4501);
                INSERT INTO world_town_starts VALUES(81);
                INSERT INTO world_spawns(id,source,source_row,ordinal) VALUES(16799,'x',0,0);
                INSERT INTO world_drop_rules VALUES(851,2,0,5000),(7003,2,0,0);
            """)
            template = dict(appearance=4500, name='LICH', level=70, size=100, weapons=[0, 0], hp=8557, armor=477,
                            resistance=[70, 70, 70, 130, 130, 180])
            db.execute("INSERT INTO world_reference_rules VALUES('MONSTER_TEMPLATE',4501,?)", (json.dumps(template),))
            for _ in range(2):
                manager.quest_content(db, None)
            spawns = db.execute("SELECT id,zone,prototype,hp,x0,z0,x1,z1 FROM world_spawns WHERE prototype=4501 ORDER BY id").fetchall()
            self.assertEqual(len(spawns), 12)
            self.assertEqual(spawns[0], (16800, 2, 4501, 8557, 13490, 18770, 13590, 18670))
            self.assertEqual(db.execute("SELECT count(*) FROM world_spawn_conditions WHERE enabled=1").fetchone()[0], 12)
            self.assertEqual(db.execute("SELECT drop_id,item,chance FROM world_drop_rules WHERE slot=2 ORDER BY drop_id").fetchall(),
                             [(851, 379078000, 5000), (7003, 910117000, 10000)])
            db.execute("UPDATE world_drop_rules SET item=1 WHERE drop_id=851")
            with self.assertRaisesRegex(ValueError, 'conflicts'):
                manager.quest_content(db, None)

    def test_monster_magic_and_accessory_rules_are_idempotent_and_refuse_conflicts(self):
        for folder, name, rows, migrate, category, field in (
            ("reference1453", "MONSTER_MAGIC.json", [dict(sSid=100 + key, byMagicAttack=key % 6) for key in range(700)],
             manager.monster_magic, "MONSTER_MAGIC", "byMagicAttack"),
            ("reference2086", "ACCESSORY_UPGRADE.json",
             [dict(nIndex=300000 + key, strNote="(+0 -> +1)", nOriginType=18, nOriginItem=10000 + key,
                   nReqItem1=379159000, nReqNoah=500000, nGiveItem=100, nNPCNum=5001) for key in range(300)],
             manager.accessory_compound, "ACCESSORY_UPGRADE", "nReqNoah"),
        ):
            (self.root / "logs" / folder).mkdir(parents=True, exist_ok=True)
            (self.root / "logs" / folder / name).write_text(json.dumps(rows), encoding="utf-8")
            with manager.connect(self.save) as db:
                migrate(db, None)
                first = db.execute("SELECT rule_id,data FROM world_reference_rules WHERE table_name=? ORDER BY rule_id", (category,)).fetchall()
                migrate(db, None)
                self.assertEqual(first, db.execute("SELECT rule_id,data FROM world_reference_rules WHERE table_name=? ORDER BY rule_id", (category,)).fetchall())
                self.assertEqual(len(first), len(rows))
                db.execute("UPDATE world_reference_rules SET data=? WHERE table_name=? AND rule_id=?", (json.dumps({field: 1}), category, first[0][0]))
            with self.assertRaisesRegex(ValueError, 'conflicts'):
                with manager.connect(self.save) as db:
                    migrate(db, None)

    def test_accessory_recipes_repair_old_saves_once_and_keep_existing_rows(self):
        self.assertIn(('035-accessory-recipes', manager.accessory_recipes), self.shipped)
        count = lambda db: db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='ACCESSORY_UPGRADE'").fetchone()[0]
        with manager.connect(self.save) as db:
            for key in range(300):
                db.execute("INSERT INTO world_reference_rules VALUES('ACCESSORY_UPGRADE',?,?)", (key, json.dumps({'nReqNoah': 500000})))
        full = self.root / "full-template.json"
        manager.export_template(self.save, full)
        with manager.connect(self.save) as db:
            db.execute("DELETE FROM world_reference_rules WHERE table_name='ACCESSORY_UPGRADE'")
            db.execute("INSERT INTO lobby_accounts VALUES('private','secret')")
        migrations = ((manager.REVISION, manager.delos), ('010-accessory-compound', manager.accessory_compound),
                      ('035-accessory-recipes', manager.accessory_recipes))
        with patch.object(manager, 'MIGRATIONS', migrations[:2]):
            manager.prepare(self.save, self.template, Path("server"))  # old save: 010 recorded without data
        with manager.connect(self.save, True) as db:
            self.assertEqual(count(db), 0)
        self.template.parent.mkdir(exist_ok=True)
        full.replace(self.template)
        with patch.object(manager, 'MIGRATIONS', migrations):
            manager.prepare(self.save, self.template, Path("server"))
            with manager.connect(self.save, True) as db:
                self.assertEqual(count(db), 300)
                self.assertEqual(db.execute("SELECT * FROM lobby_accounts").fetchall(), [("private", "secret")])
                self.assertEqual(db.execute("SELECT count(*) FROM reko_content_migrations").fetchone()[0], 3)
                rows = db.execute("SELECT * FROM world_reference_rules ORDER BY 1,2").fetchall()
            manager.prepare(self.save, self.template, Path("server"))
            with manager.connect(self.save, True) as db:
                self.assertEqual(db.execute("SELECT * FROM world_reference_rules ORDER BY 1,2").fetchall(), rows)
            # A customized, partially deleted set is preserved and nothing is added or conflicts.
            with manager.connect(self.save) as db:
                db.execute("DELETE FROM world_reference_rules WHERE table_name='ACCESSORY_UPGRADE' AND rule_id>0")
                db.execute("UPDATE world_reference_rules SET data='{\"nReqNoah\":1}' WHERE table_name='ACCESSORY_UPGRADE'")
                db.execute("DELETE FROM reko_content_migrations WHERE revision='035-accessory-recipes'")
            manager.prepare(self.save, self.template, Path("server"))
            with manager.connect(self.save, True) as db:
                self.assertEqual(db.execute("SELECT data FROM world_reference_rules WHERE table_name='ACCESSORY_UPGRADE'").fetchall(), [('{"nReqNoah":1}',)])
                self.assertEqual(db.execute("SELECT count(*) FROM reko_content_migrations").fetchone()[0], 3)

    def test_accessory_recipes_missing_or_short_template_raises_and_records_nothing(self):
        migrations = ((manager.REVISION, manager.delos), ('035-accessory-recipes', manager.accessory_recipes))
        with patch.object(manager, 'MIGRATIONS', migrations):
            before = self.save.read_bytes()
            with self.assertRaisesRegex(ValueError, "original inputs or an updated world template"):
                manager.prepare(self.save, self.template, Path("server"))
            self.assertEqual(self.save.read_bytes(), before)
            with manager.connect(self.save) as db:
                for key in range(299):
                    db.execute("INSERT INTO world_reference_rules VALUES('ACCESSORY_UPGRADE',?,'{}')", (key,))
            manager.export_template(self.save, self.template)
            with manager.connect(self.save) as db:
                db.execute("DELETE FROM world_reference_rules WHERE table_name='ACCESSORY_UPGRADE'")
            before = self.save.read_bytes()
            with self.assertRaisesRegex(ValueError, "predates this migration"):
                manager.prepare(self.save, self.template, Path("server"))
            self.assertEqual(self.save.read_bytes(), before)  # nothing published, revision not recorded

    def test_world_events_import_waves_keep_owner_schedule_edits_and_use_template_fallback(self):
        rows = [dict(sIndex=key, bLevel=2 if key < 56 else 3, bStage=key % 56 + 1, bStageLevel=1, sTime=310,
                     sSid=1000 + key, sCount=5, sPosX=126, sPosZ=126, bRange=45) for key in range(224)]
        (self.root / "logs/reference1453").mkdir(parents=True)
        (self.root / "logs/reference1453/MONSTER_CHALLENGE_SUMMON_LIST.json").write_text(json.dumps(rows), encoding="utf-8")
        with manager.connect(self.save) as db:
            db.execute("INSERT INTO lobby_accounts VALUES('private','secret')")
            manager.world_events(db, None)
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='EVENT_SCHEDULE' AND rule_id=1",
                       (json.dumps(dict(event="temple", time="21:00")),))
            manager.world_events(db, None)
            self.assertEqual(db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='MONSTER_CHALLENGE_SUMMON_LIST'").fetchone()[0], 224)
            self.assertEqual(json.loads(db.execute("SELECT data FROM world_reference_rules WHERE table_name='EVENT_SCHEDULE' AND rule_id=1").fetchone()[0])["time"], "21:00")
            schedule = {key: json.loads(data) for key, data in db.execute("SELECT rule_id,data FROM world_reference_rules WHERE table_name='EVENT_SCHEDULE'")}
            self.assertEqual(schedule[2]["level_min"], 45)
            self.assertEqual(schedule[3]["zones"], [61, 62, 64])
            self.assertEqual(db.execute("SELECT password FROM lobby_accounts").fetchone()[0], 'secret')
        manager.export_template(self.save, self.template)
        with manager.connect(self.save) as db:
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='MONSTER_CHALLENGE_SUMMON_LIST' AND rule_id=3",
                       (json.dumps(dict(sSid=1)),))
        with self.assertRaisesRegex(ValueError, 'wave customization'):
            with manager.connect(self.save) as db:
                manager.world_events(db, None)
        (self.root / "logs/reference1453/MONSTER_CHALLENGE_SUMMON_LIST.json").unlink()
        target = self.root / "friend.db"
        world(target)
        with manager.connect(target) as db:
            manager.world_events(db, self.template)
            self.assertEqual(db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='MONSTER_CHALLENGE_SUMMON_LIST'").fetchone()[0], 224)
        partial = self.root / "partial.db"
        world(partial)
        (self.root / "logs/reference1453/MONSTER_CHALLENGE_SUMMON_LIST.json").write_text(json.dumps(rows[:56]), encoding="utf-8")
        with self.assertRaisesRegex(ValueError, 'incomplete'):
            with manager.connect(partial) as db:
                manager.world_events(db, None)

    def test_siege_schedule_moves_only_the_shipped_row_and_is_idempotent(self):
        rows = [dict(sIndex=key, bLevel=2 if key < 56 else 3, bStage=key % 56 + 1, bStageLevel=1, sTime=310,
                     sSid=1000 + key, sCount=5, sPosX=126, sPosZ=126, bRange=45) for key in range(224)]
        (self.root / "logs/reference1453").mkdir(parents=True)
        (self.root / "logs/reference1453/MONSTER_CHALLENGE_SUMMON_LIST.json").write_text(json.dumps(rows), encoding="utf-8")
        siege = "SELECT data FROM world_reference_rules WHERE table_name='EVENT_SCHEDULE' AND rule_id=5"
        with manager.connect(self.save) as db:
            manager.world_events(db, None)
            for _ in range(2):
                manager.siege_schedule(db, None)
            row = json.loads(db.execute(siege).fetchone()[0])
            self.assertEqual((row["time"], row["countdown_minutes"], row["minutes"]), ("19:50", 10, 60))
            self.assertEqual(json.loads(db.execute("SELECT data FROM world_reference_rules WHERE table_name='EVENT_SCHEDULE' AND rule_id=3").fetchone()[0])["time"], "20:00")
            edited = json.dumps(dict(manager.EVENT_SCHEDULE[5], time="18:00"), sort_keys=True)
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='EVENT_SCHEDULE' AND rule_id=5", (edited,))
            manager.siege_schedule(db, None)
            self.assertEqual(db.execute(siege).fetchone()[0], edited)

    def test_border_defence_rules_seed_once_and_keep_owner_edits(self):
        rule = "SELECT data FROM world_reference_rules WHERE table_name='BDW_RULE' AND rule_id=1"
        with manager.connect(self.save) as db:
            db.execute("INSERT INTO lobby_accounts VALUES('private','secret')")
            manager.border_defence(db, None)
            brackets = [json.loads(r[0]) for r in db.execute("SELECT data FROM world_reference_rules WHERE table_name='BDW_BRACKET' ORDER BY rule_id")]
            self.assertEqual([(b["level_min"], b["level_max"]) for b in brackets], [(50, 59), (60, 69), (70, 80)])
            self.assertTrue(all(b["monument_hp"] > 0 for b in brackets))
            data = json.loads(db.execute(rule).fetchone()[0])
            self.assertEqual((data["fight_minutes"], data["room_size"], data["signup_minutes"]), (20, 8, 5))
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='BDW_BRACKET' AND rule_id=2",
                       (json.dumps(dict(manager.BDW_BRACKETS[2], monument_hp=1234)),))
            manager.border_defence(db, None)
            edited = json.loads(db.execute("SELECT data FROM world_reference_rules WHERE table_name='BDW_BRACKET' AND rule_id=2").fetchone()[0])
            self.assertEqual(edited["monument_hp"], 1234)
            self.assertEqual(manager.BDW_BRACKETS[2]["monument_hp"], 80000, "shipped defaults stay unchanged")
            self.assertEqual(db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name IN ('BDW_RULE','BDW_BRACKET')").fetchone()[0], 4)
            self.assertEqual(db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='EVENT_SCHEDULE'").fetchone()[0], 0,
                             "no Border Defence War schedule ships")
            self.assertEqual(db.execute("SELECT password FROM lobby_accounts").fetchone()[0], 'secret')

    def test_border_defence_owner_rules_update_only_shipped_rows(self):
        rule = "SELECT data FROM world_reference_rules WHERE table_name='BDW_RULE' AND rule_id=1"
        bracket = "SELECT data FROM world_reference_rules WHERE table_name='BDW_BRACKET' AND rule_id=?"
        with manager.connect(self.save) as db:
            manager.border_defence(db, None)
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='BDW_BRACKET' AND rule_id=3",
                       (json.dumps(dict(manager.BDW_BRACKETS[3], monument_hp=1234), sort_keys=True),))
            db.execute("INSERT INTO world_reference_rules VALUES('EVENT_SCHEDULE',7,'{\"event\": \"temple\"}')")
            for _ in range(2):
                manager.border_defence_owner(db, None)
            data = json.loads(db.execute(rule).fetchone()[0])
            self.assertEqual((data["signup_minutes"], data["signup_reminder_minutes"], data["win_item"],
                              data["participation_np"], data["win_np"]), (10, 5, 379154000, 75, 0))
            self.assertEqual(json.loads(db.execute(bracket, (1,)).fetchone()[0])["win_np"], 250)
            self.assertEqual(json.loads(db.execute(bracket, (2,)).fetchone()[0])["win_np"], 300)
            edited = json.loads(db.execute(bracket, (3,)).fetchone()[0])
            self.assertEqual((edited["monument_hp"], edited.get("win_np")), (1234, None), "owner edits are kept")
            schedule = {r[0]: json.loads(r[1]) for r in db.execute("SELECT rule_id,data FROM world_reference_rules WHERE table_name='EVENT_SCHEDULE'")}
            self.assertEqual(schedule[6], dict(event="bdw", days="daily", time="12:00", enabled=True))
            self.assertEqual(schedule[7], {"event": "temple"}, "an existing owner row is kept")
            # An owner-edited rule row is kept too.
            db.execute("UPDATE world_reference_rules SET data='{}' WHERE table_name='BDW_RULE'")
            manager.border_defence_owner(db, None)
            self.assertEqual(db.execute(rule).fetchone()[0], '{}')

    def test_border_defence_monuments_move_only_shipped_placements(self):
        rule = "SELECT data FROM world_reference_rules WHERE table_name='BDW_RULE' AND rule_id=1"
        with manager.connect(self.save) as db:
            manager.border_defence(db, None)
            manager.border_defence_owner(db, None)
            data = json.loads(db.execute(rule).fetchone()[0])
            data["elmorad_monument"] = [100, 100]
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='BDW_RULE'", (json.dumps(data),))
            for _ in range(2):
                manager.border_defence_monuments(db, None)
            moved = json.loads(db.execute(rule).fetchone()[0])
            self.assertEqual((moved["karus_monument"], moved["elmorad_monument"]), ([44, 128], [100, 100]))
            self.assertEqual(moved["win_item"], 379154000, "other fields are kept")
            db.execute("UPDATE world_reference_rules SET data='{}' WHERE table_name='BDW_RULE'")
            manager.border_defence_monuments(db, None)
            self.assertEqual(db.execute(rule).fetchone()[0], '{}')

    def test_border_defence_monument_hp_raises_only_shipped_values(self):
        bracket = "SELECT data FROM world_reference_rules WHERE table_name='BDW_BRACKET' AND rule_id=?"
        with manager.connect(self.save) as db:
            manager.border_defence(db, None)
            manager.border_defence_owner(db, None)
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='BDW_BRACKET' AND rule_id=2",
                       (json.dumps(dict(manager.BDW_BRACKETS[2], monument_hp=1234, win_np=300), sort_keys=True),))
            for _ in range(2):
                manager.border_defence_monument_hp(db, None)
            rows = {key: json.loads(db.execute(bracket, (key,)).fetchone()[0]) for key in (1, 2, 3)}
            self.assertEqual([rows[key]["monument_hp"] for key in (1, 2, 3)], [500000, 1234, 1200000])
            self.assertEqual((rows[1]["win_np"], rows[3]["monument_armor"]), (250, 500), "other fields are kept")
            for _ in range(2):
                manager.border_defence_monument_hp_4x(db, None)
            rows = {key: json.loads(db.execute(bracket, (key,)).fetchone()[0]) for key in (1, 2, 3)}
            self.assertEqual([rows[key]["monument_hp"] for key in (1, 2, 3)], [200000, 1234, 480000])
            for _ in range(2):
                manager.border_defence_monument_hp_2x(db, None)
            rows = {key: json.loads(db.execute(bracket, (key,)).fetchone()[0]) for key in (1, 2, 3)}
            self.assertEqual([rows[key]["monument_hp"] for key in (1, 2, 3)], [100000, 1234, 240000])
            db.execute("DELETE FROM world_reference_rules WHERE table_name='BDW_BRACKET'")
            manager.border_defence_monument_hp(db, None)

    def test_patrol_routes_fill_only_matched_unreadable_routes_and_are_idempotent(self):
        with closing(sqlite3.connect(':memory:')) as db:
            db.execute("CREATE TABLE world_spawns(id INTEGER PRIMARY KEY,monster INTEGER,zone INTEGER,prototype INTEGER,"
                       "direction INTEGER,x0 INTEGER,z0 INTEGER,x1 INTEGER,z1 INTEGER,move_type INTEGER,path TEXT)")
            (zone, proto, x0, z0, x1, z1, direction), route = next(iter(manager.PATROL_FALLBACK_021.items()))
            base = (0, zone, proto, direction, x0, z0, x1, z1, 3)
            db.executemany("INSERT INTO world_spawns VALUES(?,?,?,?,?,?,?,?,?,?,?)", [
                (1, *base, '5,2806E+14'),                       # matched and unreadable: filled
                (2, *base, '0999099909990999'),                 # readable (customised): kept
                (3, 0, zone, proto, direction + 1, x0, z0, x1, z1, 3, '5,2806E+14'),  # other facing: kept
                (4, 0, 21, proto, direction, x0, z0, x1, z1, 3, '5,2806E+14'),        # Moradon map: kept
                (5, 0, zone, proto, direction, x0, z0, x1, z1, 1, '5,2806E+14'),      # roaming type: kept
            ])
            for _ in range(2):
                manager.patrol_routes(db, None)
            paths = dict(db.execute("SELECT id,path FROM world_spawns"))
            self.assertEqual(paths, {1: route, 2: '0999099909990999', 3: '5,2806E+14', 4: '5,2806E+14', 5: '5,2806E+14'})

    def test_armour_set_bonuses_are_added_once_and_keep_local_edits(self):
        with closing(sqlite3.connect(':memory:')) as db:
            db.execute("CREATE TABLE world_reference_rules(table_name TEXT,rule_id INTEGER,data TEXT,PRIMARY KEY(table_name,rule_id))")
            db.execute("INSERT INTO world_reference_rules VALUES('SET_ITEM',1110018,'{\"hp\":1}')")
            for _ in range(2):
                manager.armour_set_bonuses(db, None)
            self.assertEqual(db.execute("SELECT count(*) FROM world_reference_rules").fetchone()[0], 416)
            self.assertEqual(db.execute("SELECT data FROM world_reference_rules WHERE rule_id=1110018").fetchone()[0], '{"hp":1}')
            row = json.loads(db.execute("SELECT data FROM world_reference_rules WHERE rule_id=1110514").fetchone()[0])
            self.assertEqual((row['hp'], row['mp'], row['str'], row['sta'], row['fire'], row['lightning']), (150, 50, 1, 2, 5, 5))

    def test_monster_evasion_is_added_once_and_keeps_local_edits(self):
        with closing(sqlite3.connect(':memory:')) as db:
            db.execute("CREATE TABLE world_reference_rules(table_name TEXT,rule_id INTEGER,data TEXT,PRIMARY KEY(table_name,rule_id))")
            db.execute("INSERT INTO world_reference_rules VALUES('MONSTER_EVADE',100,'{\"evade\":99}')")
            for _ in range(2):
                manager.monster_evasion(db, None)
            self.assertEqual(db.execute("SELECT count(*) FROM world_reference_rules").fetchone()[0], 796)
            self.assertEqual(db.execute("SELECT data FROM world_reference_rules WHERE rule_id=100").fetchone()[0], '{"evade":99}')
            self.assertEqual(json.loads(db.execute("SELECT data FROM world_reference_rules WHERE rule_id=101").fetchone()[0]), {'evade': 8})

    def test_letters_migration_creates_mailbox_once_and_keeps_mail(self):
        with closing(sqlite3.connect(':memory:')) as db:
            for _ in range(2):
                manager.letters(db, None)
            db.execute("INSERT INTO character_letters(account,slot,sender,subject,body,sent_at) VALUES('a',0,'s',x'01',x'02',1)")
            manager.letters(db, None)
            self.assertEqual(db.execute("SELECT count(*) FROM character_letters").fetchone()[0], 1)
            names = {r[1] for r in db.execute("PRAGMA table_info(character_letters)")}
            self.assertLessEqual({'account', 'slot', 'status', 'claimed', 'returned', 'sent_at'}, names)

    def test_item_seal_migration_adds_flag_columns_once_and_keeps_items(self):
        with closing(sqlite3.connect(':memory:')) as db:
            manager.item_seal(db, None)  # a save without player tables is fine
            db.execute("CREATE TABLE character_inventory(account TEXT,slot INTEGER,inventory_slot INTEGER,item_id INTEGER,durability INTEGER,count INTEGER)")
            db.execute("CREATE TABLE account_storage(account TEXT,position INTEGER,item_id INTEGER,durability INTEGER,count INTEGER)")
            db.execute("CREATE TABLE character_costumes(account TEXT,slot INTEGER,costume_slot INTEGER,item_id INTEGER,durability INTEGER)")
            db.execute("INSERT INTO character_costumes VALUES('a',0,0,508013318,100)")
            db.execute("INSERT INTO character_inventory VALUES('a',0,3,110110001,100,1)")
            for _ in range(2):
                manager.item_seal(db, None)
            self.assertEqual(db.execute("SELECT item_id,flag FROM character_inventory").fetchall(), [(110110001, 0)])
            self.assertIn('flag', {r[1] for r in db.execute("PRAGMA table_info(account_storage)")})
            self.assertEqual(db.execute("SELECT item_id,flag FROM character_costumes").fetchall(), [(508013318, 0)])
            self.assertEqual(db.execute("SELECT count(*) FROM account_seal_passwords").fetchone()[0], 0)

    def test_online_characters_migration_creates_table_once_and_keeps_rows(self):
        with closing(sqlite3.connect(':memory:')) as db:
            manager.online_characters(db, None)
            db.execute("INSERT INTO online_characters VALUES('a',1,5)")
            manager.online_characters(db, None)
            self.assertEqual(db.execute("SELECT account,slot,since FROM online_characters").fetchall(), [('a', 1, 5)])

    def test_clan_fund_migration_creates_tables_once_and_keeps_rows(self):
        with closing(sqlite3.connect(':memory:')) as db:
            manager.clan_fund(db, None)
            db.execute("INSERT INTO clan_funds(clan_id,balance) VALUES(1,70)")
            manager.clan_fund(db, None)
            self.assertEqual(db.execute("SELECT clan_id,balance,auto_contribution FROM clan_funds").fetchall(), [(1, 70, 1)])
            self.assertEqual(db.execute("SELECT count(*) FROM clan_donations").fetchone()[0], 0)

    def test_clan_marks_migration_preserves_data_and_constraints(self):
        with closing(sqlite3.connect(':memory:')) as db:
            db.execute('PRAGMA foreign_keys=ON')
            db.execute('CREATE TABLE clans(id INTEGER PRIMARY KEY)')
            db.execute('INSERT INTO clans VALUES(1)')
            manager.clan_marks(db, None)
            db.execute("INSERT INTO clan_marks VALUES(1,7,x'01')")
            manager.clan_marks(db, None)
            self.assertEqual(db.execute('SELECT version,image FROM clan_marks').fetchall(), [(7,b'\x01')])
            with self.assertRaises(sqlite3.IntegrityError):
                db.execute('UPDATE clan_marks SET version=32768')
            manager.clan_marks(db, None)
            db.execute('DELETE FROM clans WHERE id=1')
            self.assertEqual(db.execute('SELECT count(*) FROM clan_marks').fetchone()[0], 0)
            self.assertEqual(db.execute('SELECT clan_id,version FROM clan_mark_versions').fetchall(), [(1,7)])

    def test_armour_shop_tiers_migration_adds_exclusions_once_and_keeps_owner_edits(self):
        with closing(sqlite3.connect(':memory:')) as db:
            db.execute("CREATE TABLE world_reference_rules(table_name TEXT,rule_id INTEGER,data TEXT,PRIMARY KEY(table_name,rule_id))")
            db.execute("""INSERT INTO world_reference_rules VALUES('SHOP_EXCLUDED_FAMILY',204,'{"owner":1}')""")
            for _ in range(2):
                manager.armour_shop_tiers(db, None)
            rows = dict(db.execute("SELECT rule_id,data FROM world_reference_rules WHERE table_name='SHOP_EXCLUDED_FAMILY'"))
            self.assertEqual(set(rows), set(manager.SHOP_EXCLUDED_FAMILIES))
            self.assertEqual(rows[204], '{"owner":1}')
            self.assertFalse({201, 202, 203, 243, 263, 283} & set(rows))

    def test_weapon_shop_grades_migration_adds_caps_once_and_keeps_owner_edits(self):
        with closing(sqlite3.connect(':memory:')) as db:
            db.execute("CREATE TABLE world_reference_rules(table_name TEXT,rule_id INTEGER,data TEXT,PRIMARY KEY(table_name,rule_id))")
            db.execute("""INSERT INTO world_reference_rules VALUES('SHOP_MAX_GRADE',101,'{"max_grade": 3}')""")
            for _ in range(2):
                manager.weapon_shop_grades(db, None)
            rows = dict(db.execute("SELECT rule_id,data FROM world_reference_rules WHERE table_name='SHOP_MAX_GRADE'"))
            self.assertEqual(rows, {101: '{"max_grade": 3}', 201: '{"max_grade": 1}'})

    def test_sundries_shop_items_migration_adds_items_once_and_keeps_owner_edits(self):
        with closing(sqlite3.connect(':memory:')) as db:
            db.execute("CREATE TABLE world_reference_rules(table_name TEXT,rule_id INTEGER,data TEXT,PRIMARY KEY(table_name,rule_id))")
            db.execute("""INSERT INTO world_reference_rules VALUES('SHOP_EXCLUDED_ITEM',379007000,'{"name": "edited"}')""")
            for _ in range(2):
                manager.sundries_shop_items(db, None)
            rows = dict(db.execute("SELECT rule_id,data FROM world_reference_rules WHERE table_name='SHOP_EXCLUDED_ITEM'"))
            self.assertEqual(len(rows), 68)
            self.assertEqual(rows[379007000], '{"name": "edited"}')
            self.assertIn(910165000, rows)
            # Kept on sale: prayers, class stones, Silver bar, Transformation Gem, Firecracker, coins,
            # transformation scroll, enchant scrolls, arrows.
            self.assertFalse({379001000, 379059000, 379067000, 379091000, 379094000, 379107000, 381001000, 389155000, 391010000} & set(rows))

    def test_orc_talisman_drop_migration_swaps_only_dusk_orc(self):
        with closing(sqlite3.connect(':memory:')) as db:
            db.execute("CREATE TABLE world_drop_rules(drop_id INTEGER,slot INTEGER,item INTEGER,chance INTEGER)")
            db.executemany("INSERT INTO world_drop_rules VALUES(?,?,?,?)", [
                (1671, 3, 910021000, 2500), (1672, 3, 910021000, 2500), (1673, 3, 910021000, 2500),
                (1672, 4, 389018000, 5000)])
            for _ in range(2):
                manager.orc_talisman_drop(db, None)
            self.assertEqual(db.execute("SELECT drop_id,slot,item,chance FROM world_drop_rules ORDER BY drop_id,slot").fetchall(),
                             [(1671, 3, 910021000, 2500), (1672, 3, 379277000, 2500), (1672, 4, 389018000, 5000),
                              (1673, 3, 910021000, 2500)])

    def loot_db(self):
        db = sqlite3.connect(':memory:')
        self.addCleanup(db.close)
        db.execute("CREATE TABLE world_drop_rules(drop_id INTEGER,slot INTEGER,item INTEGER,chance INTEGER,PRIMARY KEY(drop_id,slot))")
        db.execute("CREATE TABLE world_drop_groups(group_id INTEGER,slot INTEGER,item INTEGER,PRIMARY KEY(group_id,slot))")
        return db

    def loot_rows(self, db, drop):
        return db.execute("SELECT slot,item,chance FROM world_drop_rules WHERE drop_id=? ORDER BY slot", (drop,)).fetchall()

    def test_monster_loot_upgrades_matching_table_ignoring_zero_rows(self):
        data = json.loads(manager.MONSTER_LOOT.read_text(encoding="utf-8"))
        table = data["tables"][0]
        db = self.loot_db()
        rows = [tuple(r) for r in table["before"]] + [(9, 0, 5000), (10, 123, 0)]
        db.executemany("INSERT INTO world_drop_rules VALUES(?,?,?,?)", [(table["id"], *r) for r in rows])
        manager.monster_loot(db, None)
        self.assertEqual(self.loot_rows(db, table["id"]), [tuple(r) for r in table["after"]])

    def test_monster_loot_keeps_customised_tables_and_is_idempotent(self):
        data = json.loads(manager.MONSTER_LOOT.read_text(encoding="utf-8"))
        custom, plain = data["tables"][0], data["tables"][1]
        db = self.loot_db()
        edited = [tuple(r) for r in custom["before"]]
        edited[0] = (edited[0][0], edited[0][1], edited[0][2] + 1)
        db.executemany("INSERT INTO world_drop_rules VALUES(?,?,?,?)", [(custom["id"], *r) for r in edited])
        db.executemany("INSERT INTO world_drop_rules VALUES(?,?,?,?)", [(plain["id"], *r) for r in plain["before"]])
        for _ in range(2):
            manager.monster_loot(db, None)
        self.assertEqual(self.loot_rows(db, custom["id"]), edited)
        self.assertEqual(self.loot_rows(db, plain["id"]), [tuple(r) for r in plain["after"]])
        for table in data["tables"]:  # tables already at "after" stay as they are
            db.execute("DELETE FROM world_drop_rules WHERE drop_id=?", (table["id"],))
            db.executemany("INSERT INTO world_drop_rules VALUES(?,?,?,?)", [(table["id"], *r) for r in table["after"]])
        snapshot = db.execute("SELECT * FROM world_drop_rules ORDER BY 1,2").fetchall()
        manager.monster_loot(db, None)
        self.assertEqual(db.execute("SELECT * FROM world_drop_rules ORDER BY 1,2").fetchall(), snapshot)

    def test_monster_loot_adds_missing_groups_and_keeps_existing_ones(self):
        data = json.loads(manager.MONSTER_LOOT.read_text(encoding="utf-8"))
        kept, other = list(data["groups"])[:2]
        db = self.loot_db()
        db.execute("INSERT INTO world_drop_groups VALUES(?,0,42)", (int(kept),))
        for _ in range(2):
            manager.monster_loot(db, None)
        self.assertEqual(db.execute("SELECT slot,item FROM world_drop_groups WHERE group_id=?", (int(kept),)).fetchall(), [(0, 42)])
        self.assertEqual(db.execute("SELECT item FROM world_drop_groups WHERE group_id=? ORDER BY slot", (int(other),)).fetchall(),
                         [(i,) for i in data["groups"][other]])

    def test_monster_loot_is_registered_after_accessory_recipes_and_fresh_save_applies_it(self):
        names = [revision for revision, _ in self.shipped]
        self.assertEqual(names[names.index('035-accessory-recipes'):][:2], ['035-accessory-recipes', '036-monster-loot'])
        db = self.loot_db()
        db.execute("CREATE TABLE reko_content_migrations(revision TEXT PRIMARY KEY, applied_at TEXT NOT NULL)")
        with patch.object(manager, 'MIGRATIONS', ((manager.REVISION, lambda d, t: None), ('036-monster-loot', manager.monster_loot))):
            manager.migrate_content(db)
            manager.migrate_content(db)
        self.assertEqual(db.execute("SELECT count(*) FROM reko_content_migrations").fetchone()[0], 2)
        self.assertGreater(db.execute("SELECT count(*) FROM world_drop_groups").fetchone()[0], 0)

    def test_monster_loot_failure_rolls_back_with_the_save(self):
        def fail(db, template):
            manager.monster_loot(db, template)
            raise ValueError("later failure")
        with manager.connect(self.save) as db:
            db.execute("DROP TABLE world_drop_rules")
            db.execute("DROP TABLE world_drop_groups")
            db.execute("CREATE TABLE world_drop_rules(drop_id INTEGER,slot INTEGER,item INTEGER,chance INTEGER,PRIMARY KEY(drop_id,slot))")
            db.execute("CREATE TABLE world_drop_groups(group_id INTEGER,slot INTEGER,item INTEGER,PRIMARY KEY(group_id,slot))")
        before = self.save.read_bytes()
        with patch.object(manager, 'MIGRATIONS', ((manager.REVISION, manager.delos), ('036-monster-loot', fail))):
            with self.assertRaisesRegex(ValueError, "later failure"):
                manager.prepare(self.save, self.template, Path("server"))
        self.assertEqual(self.save.read_bytes(), before)

    def test_monster_loot_data_is_sane(self):
        data = json.loads(manager.MONSTER_LOOT.read_text(encoding="utf-8"))
        template = manager.template_data(Path(__file__).resolve().parents[1] / "data/world-template.json")["tables"]
        groups = {int(g) for g in data["groups"]} | {r[0] for r in template["world_drop_groups"]["rows"]}
        for group, items in data["groups"].items():
            self.assertEqual(len(items), 30, group)
        tables = {t["id"]: t["after"] for t in data["tables"]}
        for drop, rows in tables.items():
            slots = [r[0] for r in rows]
            self.assertEqual(len(slots), len(set(slots)), drop)
            for slot, item, chance in rows:
                self.assertTrue(0 <= slot <= 4, drop)
                self.assertTrue(1 <= chance <= 10000, (drop, slot))
                if slot <= 1:
                    self.assertTrue(item < 100 or item in groups, (drop, slot, item))
        for drop in (*range(500, 506), *range(550, 556), 510, 512, 6906, 6929, 1204, 1211, 1254, 6910,
                     1303, 1310, 1353, 6911,
                     7016, 8005, 8006, 8011, 8016):
            members = {}
            for group, _, item in template["world_drop_groups"]["rows"]:
                members.setdefault(group, []).append(item)
            rate = sum(chance * (members.get(item, []).count(379021000) / 30 if slot < 2 else item == 379021000)
                       for slot, item, chance in tables.get(drop, ()))
            self.assertLessEqual(rate, 3, drop)

    def test_kecoon_kekuri_ring_migration_lowers_only_ordinary_kecoons(self):
        with closing(sqlite3.connect(':memory:')) as db:
            db.execute("CREATE TABLE world_drop_rules(drop_id INTEGER,slot INTEGER,item INTEGER,chance INTEGER)")
            db.executemany("INSERT INTO world_drop_rules VALUES(?,?,?,?)", [
                (150, 4, 330310014, 200), (159, 4, 330310014, 200), (161, 3, 330310014, 7500),
                (111, 3, 330310014, 7500), (152, 4, 330310014, 500), (150, 3, 379251000, 200)])
            for _ in range(2):
                manager.kecoon_kekuri_ring(db, None)
            self.assertEqual(db.execute("SELECT drop_id,slot,chance FROM world_drop_rules ORDER BY drop_id,slot").fetchall(),
                             [(111, 3, 7500), (150, 3, 200), (150, 4, 10), (152, 4, 500), (159, 4, 10), (161, 3, 7500)])

    def test_kecoon_ring_owner_rates_keep_bosses_and_edited_rows(self):
        with closing(sqlite3.connect(':memory:')) as db:
            db.execute("CREATE TABLE world_drop_rules(drop_id INTEGER,slot INTEGER,item INTEGER,chance INTEGER)")
            db.executemany("INSERT INTO world_drop_rules VALUES(?,?,?,?)", [
                (100, 3, 330310014, 10), (150, 3, 330310014, 10), (105, 3, 330310014, 10),
                (159, 3, 330310014, 10), (115, 3, 330310014, 10), (152, 3, 330310014, 500),
                (161, 3, 330310014, 7500), (150, 4, 379251000, 10)])
            for _ in range(2):
                manager.kecoon_ring_owner_rates(db, None)
            self.assertEqual(db.execute("SELECT drop_id,slot,chance FROM world_drop_rules ORDER BY drop_id,slot").fetchall(),
                             [(100, 3, 3), (105, 3, 3), (115, 3, 4), (150, 3, 3), (150, 4, 10), (152, 3, 500),
                              (159, 3, 4), (161, 3, 7500)])

    def test_burning_skeleton_group_rates_keep_edits(self):
        with closing(sqlite3.connect(':memory:')) as db:
            db.execute("CREATE TABLE world_drop_rules(drop_id INTEGER,slot INTEGER,item INTEGER,chance INTEGER)")
            db.executemany("INSERT INTO world_drop_rules VALUES(?,?,?,?)", [
                (3601, 1, 20777, 1000), (3651, 1, 20777, 800), (3671, 1, 20777, 1000),
                (3671, 4, 379080000, 1000), (1171, 1, 20777, 1000)])
            for _ in range(2):
                manager.burning_skeleton_group(db, None)
            self.assertEqual(db.execute("SELECT drop_id,slot,chance FROM world_drop_rules ORDER BY drop_id,slot").fetchall(),
                             [(1171, 1, 1000), (3601, 1, 300), (3651, 1, 800), (3671, 1, 600), (3671, 4, 1000)])

    def test_neutral_sources_rewrite_reference_paths_once(self):
        with closing(sqlite3.connect(':memory:')) as db:
            db.execute("CREATE TABLE world_reference_rules(table_name TEXT,rule_id INTEGER,data TEXT,PRIMARY KEY(table_name,rule_id))")
            rows = {1: 'X\\assets\\Server\\MAP\\karus.smd', 2: 'Y\\lCAFILES\\Map\\freezone_a.smd', 3: 'Open-KO map a.smd'}
            for rule, source in rows.items():
                db.execute("INSERT INTO world_reference_rules VALUES('HISTORICAL_WARP',?,?)",
                           (rule, json.dumps({'source': source, 'zone': 71})))
            for _ in range(2):
                manager.neutral_sources(db, None)
            result = {r: json.loads(d) for r, d in db.execute("SELECT rule_id,data FROM world_reference_rules")}
            self.assertEqual({r: v['source'] for r, v in result.items()},
                             {1: 'Open-KO map karus.smd', 2: '2086 map freezone_a.smd', 3: 'Open-KO map a.smd'})
            self.assertTrue(all(v['zone'] == 71 for v in result.values()))

    def test_template_text_is_line_per_row_json_with_valid_digest(self):
        payload = dict(format=1, schema=manager.SCHEMA, inputs={'a.csv': 'x\n'},
                       tables={'t1': {'columns': ['a', 'b'], 'rows': [[1, 'é'], [2, None]]}, 't2': {'columns': ['c'], 'rows': []}})
        text = manager.template_text(payload)
        bundle = json.loads(text)
        self.assertEqual(bundle['payload'], payload)
        self.assertEqual(bundle['sha256'], manager.digest(payload))
        self.assertIn('\n[1,"é"],\n', text)

    def run(self, result=None):
        def initialize(arguments, **kwargs):
            path = Path(arguments[-1])
            with closing(sqlite3.connect(path)) as db:
                exists = db.execute("SELECT count(*) FROM sqlite_master").fetchone()[0]
            if not exists:
                schema(path)
        with patch.object(manager.subprocess, "run", side_effect=initialize):
            return super().run(result)

    def test_war_service_respawn_updates_only_service_rows_and_is_idempotent(self):
        db = sqlite3.connect(':memory:')
        self.addCleanup(db.close)
        db.execute("CREATE TABLE world_spawns(id INTEGER PRIMARY KEY,monster INTEGER,zone INTEGER,prototype INTEGER,respawn_ms INTEGER,regen_type INTEGER)")
        rows = [(1, 0, 63, 12000, 600000, 1), (2, 0, 61, 22120, 600000, 0), (3, 0, 64, 16097, 360000, 0),
                (4, 0, 62, 12120, 16000000, 0),
                (5, 0, 63, 12001, 600000, 1),      # other prototype (keeper/guard) untouched
                (6, 0, 21, 12000, 600000, 0),      # outside the war zones untouched
                (7, 1, 63, 12000, 600000, 1)]      # monster row untouched
        db.executemany("INSERT INTO world_spawns VALUES(?,?,?,?,?,?)", rows)
        for _ in range(2):
            manager.war_service_respawn(db, None)
        got = db.execute("SELECT id,respawn_ms,regen_type FROM world_spawns ORDER BY id").fetchall()
        self.assertEqual(got, [(1, 16000000, 0), (2, 16000000, 0), (3, 16000000, 0), (4, 16000000, 0),
                               (5, 600000, 1), (6, 600000, 0), (7, 600000, 1)])

    def test_war_service_respawn_is_registered_after_monster_loot(self):
        names = [r for r, _ in self.shipped]
        self.assertEqual(names[names.index('037-war-service-respawn') - 1:][:2], ['036-monster-loot', '037-war-service-respawn'])

    def test_bdw_winner_np_updates_only_shipped_values_and_is_idempotent(self):
        rule = "SELECT data FROM world_reference_rules WHERE table_name='BDW_RULE' AND rule_id=1"
        bracket = "SELECT data FROM world_reference_rules WHERE table_name='BDW_BRACKET' AND rule_id=?"
        with manager.connect(self.save) as db:
            manager.border_defence(db, None)
            manager.border_defence_owner(db, None)
            edited = dict(manager.BDW_BRACKETS[2], win_np=321)
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='BDW_BRACKET' AND rule_id=2",
                       (json.dumps(edited, sort_keys=True),))
            for _ in range(2):
                manager.bdw_winner_np(db, None)
            self.assertEqual(json.loads(db.execute(rule).fetchone()[0])["win_np"], 500)
            self.assertEqual(json.loads(db.execute(rule).fetchone()[0])["win_item"], 379154000)
            self.assertEqual([json.loads(db.execute(bracket, (k,)).fetchone()[0])["win_np"] for k in (1, 2, 3)], [500, 321, 500])
            db.execute("UPDATE world_reference_rules SET data='{\"win_np\": 123}' WHERE table_name='BDW_RULE'")
            manager.bdw_winner_np(db, None)
            self.assertEqual(json.loads(db.execute(rule).fetchone()[0])["win_np"], 123, "an owner-edited rule is kept")

    def test_bdw_winner_np_038_stays_registered_before_the_revert(self):
        names = [r for r, _ in self.shipped]
        start = names.index('038-bdw-winner-np')
        self.assertEqual(names[start:start + 3], ['038-bdw-winner-np', '039-bdw-reward-restore', '040-troll-generated-drop'])

    def test_bdw_reward_restore_reverts_only_the_038_values_and_is_idempotent(self):
        rule = "SELECT data FROM world_reference_rules WHERE table_name='BDW_RULE' AND rule_id=1"
        bracket = "SELECT data FROM world_reference_rules WHERE table_name='BDW_BRACKET' AND rule_id=?"
        with manager.connect(self.save) as db:
            manager.border_defence(db, None)
            manager.border_defence_owner(db, None)
            manager.bdw_winner_np(db, None)
            edited = dict(manager.BDW_BRACKETS[2], win_np=321)
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='BDW_BRACKET' AND rule_id=2",
                       (json.dumps(edited, sort_keys=True),))
            for _ in range(2):
                manager.bdw_reward_restore(db, None)
            self.assertEqual(json.loads(db.execute(rule).fetchone()[0])["win_np"], 0)
            self.assertEqual(json.loads(db.execute(rule).fetchone()[0])["win_item"], 379154000)
            self.assertEqual([json.loads(db.execute(bracket, (k,)).fetchone()[0])["win_np"] for k in (1, 2, 3)], [250, 321, 400])
            db.execute("UPDATE world_reference_rules SET data='{\"win_np\": 123}' WHERE table_name='BDW_RULE'")
            manager.bdw_reward_restore(db, None)
            self.assertEqual(json.loads(db.execute(rule).fetchone()[0])["win_np"], 123, "an owner-edited rule is kept")

    def test_committed_template_has_the_restored_bdw_reward(self):
        data = manager.template_data(Path(__file__).resolve().parents[1] / "data" / "world-template.json")
        table = data["tables"]["world_reference_rules"]
        rows = {(r[0], r[1]): json.loads(r[2]) for r in table["rows"] if r[0].startswith("BDW")}
        self.assertEqual(rows[("BDW_RULE", 1)]["win_np"], 0)
        self.assertEqual([rows[("BDW_BRACKET", k)]["win_np"] for k in (1, 2, 3)], [250, 300, 400])

    def test_troll_generated_drop_lowers_only_shipped_rows_and_is_idempotent(self):
        db = sqlite3.connect(':memory:')
        self.addCleanup(db.close)
        db.execute("CREATE TABLE world_drop_rules(drop_id INTEGER,slot INTEGER,item INTEGER,chance INTEGER)")
        rows = [(1721, 0, 8, 7200), (6918, 0, 8, 7200),
                (1722, 0, 8, 5000),    # owner-edited chance kept
                (1723, 0, 2, 7200),    # other item kept
                (1724, 1, 8, 7200),    # other slot kept
                (1725, 0, 8, 7200), (1775, 0, 8, 7200),   # Troll King untouched
                (1701, 0, 8, 7200)]    # not in the list
        db.executemany("INSERT INTO world_drop_rules VALUES(?,?,?,?)", rows)
        for _ in range(2):
            manager.troll_generated_drop(db, None)
        got = db.execute("SELECT drop_id,slot,item,chance FROM world_drop_rules").fetchall()
        self.assertEqual(got, [(1721, 0, 8, 3800), (6918, 0, 8, 3800), (1722, 0, 8, 5000), (1723, 0, 2, 7200),
                               (1724, 1, 8, 7200), (1725, 0, 8, 7200), (1775, 0, 8, 7200), (1701, 0, 8, 7200)])

    def test_committed_template_has_the_troll_generated_drop(self):
        data = manager.template_data(Path(__file__).resolve().parents[1] / "data" / "world-template.json")
        slot0 = {r[0]: r for r in data["tables"]["world_drop_rules"]["rows"] if r[1] == 0}
        for drop_id in manager.TROLL_DROP_IDS:
            self.assertEqual(slot0[drop_id][2:], [8, 3800])
        for drop_id in (1725, 1726, 1727, 1775):
            self.assertEqual(slot0[drop_id][2:], [8, 7200])

    def test_scholar_cardinal_generated_drop_lowers_only_shipped_rows_and_is_idempotent(self):
        db = sqlite3.connect(':memory:')
        self.addCleanup(db.close)
        db.execute("CREATE TABLE world_drop_rules(drop_id INTEGER,slot INTEGER,item INTEGER,chance INTEGER)")
        rows = [(1204, 0, 6, 10000), (1250, 0, 5, 6200), (6910, 0, 5, 5100),
                (1211, 0, 5, 4000),    # owner-edited chance kept
                (1254, 1, 6, 6200),    # other slot kept
                (1200, 0, 5, 3800)]    # already 3800
        db.executemany("INSERT INTO world_drop_rules VALUES(?,?,?,?)", rows)
        for _ in range(2):
            manager.scholar_cardinal_generated_drop(db, None)
        got = db.execute("SELECT drop_id,slot,item,chance FROM world_drop_rules").fetchall()
        self.assertEqual(got, [(1204, 0, 6, 3800), (1250, 0, 5, 3800), (6910, 0, 5, 3800),
                               (1211, 0, 5, 4000), (1254, 1, 6, 6200), (1200, 0, 5, 3800)])

    def test_scholar_cardinal_migration_is_registered_last_and_in_the_template(self):
        names = [revision for revision, _ in self.shipped]
        index = names.index("043-scholar-cardinal-generated-drop")
        self.assertEqual(names[index - 1], "042-item-requirements")
        data = manager.template_data(Path(__file__).resolve().parents[1] / "data" / "world-template.json")
        slot0 = {r[0]: r for r in data["tables"]["world_drop_rules"]["rows"] if r[1] == 0}
        for drop_id, item, _ in manager.SCHOLAR_CARDINAL_DROPS:
            self.assertEqual(slot0[drop_id][2:], [item, 3800])

    def test_harpy_dagger_drop_lowers_only_shipped_rows_and_is_idempotent(self):
        db = sqlite3.connect(':memory:')
        self.addCleanup(db.close)
        db.execute("CREATE TABLE world_drop_rules(drop_id INTEGER,slot INTEGER,item INTEGER,chance INTEGER)")
        rows = [(2201, 2, 111110001, 1500), (2252, 2, 111110001, 1800),
                (2221, 2, 111110001, 900),         # owner-edited chance kept
                (2202, 3, 379046000, 1800),        # other item kept
                (2205, 2, 111110001, 1500)]        # Harpy Queen not in the list
        db.executemany("INSERT INTO world_drop_rules VALUES(?,?,?,?)", rows)
        for _ in range(2):
            manager.harpy_dagger_drop(db, None)
        got = db.execute("SELECT drop_id,slot,item,chance FROM world_drop_rules").fetchall()
        self.assertEqual(got, [(2201, 2, 111110001, 500), (2252, 2, 111110001, 500), (2221, 2, 111110001, 900),
                               (2202, 3, 379046000, 1800), (2205, 2, 111110001, 1500)])

    def test_harpy_dagger_migration_is_registered_last_and_in_the_template(self):
        names = [revision for revision, _ in self.shipped]
        i = names.index("044-harpy-dagger-drop")
        self.assertEqual(names[i - 1:i + 2], ["043-scholar-cardinal-generated-drop", "044-harpy-dagger-drop", "045-merchant-bots"])
        data = manager.template_data(Path(__file__).resolve().parents[1] / "data" / "world-template.json")
        dagger = {r[0]: r[3] for r in data["tables"]["world_drop_rules"]["rows"] if r[2] == manager.HARPY_DAGGER}
        for drop_id, _ in manager.HARPY_DAGGER_DROPS:
            self.assertEqual(dagger[drop_id], 99, "lowered again by migration 076")

    def test_high_class_drops_are_rare_on_ordinary_monsters_and_edits_stay(self):
        db = sqlite3.connect(':memory:')
        self.addCleanup(db.close)
        db.execute("CREATE TABLE world_drop_rules(drop_id INTEGER,slot INTEGER,item INTEGER,chance INTEGER)")
        db.executemany("INSERT INTO world_drop_rules VALUES(?,?,?,?)", [
            (2201, 2, 111110001, 500), (8007, 2, 111210001, 500),
            (8012, 2, 111210001, 700),    # owner-edited chance kept
            (2205, 2, 111110001, 500)])   # a boss is not in the list
        for _ in range(2):
            manager.high_class_drops(db, None)
        got = [r[0] for r in db.execute("SELECT chance FROM world_drop_rules")]
        self.assertEqual(got, [99, 33, 700, 500])
        data = manager.template_data(Path(__file__).resolve().parents[1] / "data" / "world-template.json")
        shipped = {tuple(r[:3]): r[3] for r in data["tables"]["world_drop_rules"]["rows"]}
        for drop_id, slot, item, old, new in manager.HIGH_CLASS_DROPS:
            self.assertLess(new, old)
            self.assertEqual(shipped[drop_id, slot, item], new)

    def test_blessed_scroll_drops_change_only_that_scroll_and_edits_stay(self):
        db = sqlite3.connect(':memory:')
        self.addCleanup(db.close)
        db.execute("CREATE TABLE world_drop_rules(drop_id INTEGER,slot INTEGER,item INTEGER,chance INTEGER)")
        db.execute("CREATE TABLE world_drop_groups(group_id INTEGER,slot INTEGER,item INTEGER,PRIMARY KEY(group_id,slot))")
        db.executemany("INSERT INTO world_drop_rules VALUES(?,?,?,?)", [
            (6924, 1, 300, 300), (8007, 1, 300, 1000),
            (8012, 1, 300, 800),    # owner-edited chance kept
            (8014, 2, 379021000, 500)])
        for _ in range(2):
            manager.blessed_scroll_drops(db, None)
        self.assertEqual(db.execute("SELECT item,chance FROM world_drop_rules").fetchall(),
                         [(30300, 300), (30301, 1000), (300, 800), (379021000, 300)])
        tables = manager.template_data(Path(__file__).resolve().parents[1] / "data" / "world-template.json")["tables"]
        rules = {tuple(r[:2]): r[2:] for r in tables["world_drop_rules"]["rows"]}
        groups = {}
        for group, _, item in tables["world_drop_groups"]["rows"]:
            groups.setdefault(group, []).append(item)
        per_myriad = lambda group, chance, item: groups[group].count(item) * chance / 30
        for drop_id, chance, group in manager.BLESSED_GROUP_DROPS:
            self.assertEqual(rules[drop_id, 1], [group, chance])
            self.assertEqual(len(groups[group]), 30)
            self.assertEqual(per_myriad(group, chance, 379021000), 50 if chance == 300 else 100)
            for item in set(groups[300]) - {379021000}:
                self.assertEqual(per_myriad(group, chance, item), per_myriad(300, chance, item))
        self.assertEqual(rules[8014, 2], [379021000, 300])

    def test_bdw_monument_decay_adds_the_default_only_when_missing(self):
        rule = "SELECT data FROM world_reference_rules WHERE table_name='BDW_RULE' AND rule_id=1"
        with manager.connect(self.save) as db:
            manager.border_defence(db, None)
            manager.border_defence_owner(db, None)
            for _ in range(2):
                manager.bdw_monument_decay(db, None)
            data = json.loads(db.execute(rule).fetchone()[0])
            self.assertEqual(data["monument_decay"], [[10, 75], [5, 50]])
            self.assertEqual(data["win_item"], 379154000, "other rule fields are kept")
            data["monument_decay"] = []
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='BDW_RULE' AND rule_id=1",
                       (json.dumps(data, sort_keys=True),))
            manager.bdw_monument_decay(db, None)
            self.assertEqual(json.loads(db.execute(rule).fetchone()[0])["monument_decay"], [], "an owner-set value is kept")

    def test_committed_template_has_the_bdw_monument_decay(self):
        data = manager.template_data(Path(__file__).resolve().parents[1] / "data" / "world-template.json")
        rows = {(r[0], r[1]): json.loads(r[2]) for r in data["tables"]["world_reference_rules"]["rows"] if r[0] == "BDW_RULE"}
        self.assertEqual(rows[("BDW_RULE", 1)]["monument_decay"], [[10, 75], [5, 50]])

    def test_item_requirements_are_registered_after_bdw_monument_decay(self):
        names = [revision for revision, _ in self.shipped]
        index = names.index("042-item-requirements")
        self.assertEqual(names[index - 1], "041-bdw-monument-decay")

    def test_item_requirements_insert_once_and_keep_edited_rows(self):
        data = json.loads(manager.ITEM_REQUIREMENTS.read_text(encoding="utf-8"))["rules"]
        self.assertEqual(data["261001007"], {"int": 62})
        self.assertTrue(all(set(need) <= {"str", "sta", "dex", "int", "cha"} and need for need in data.values()))
        with manager.connect(self.save) as db:
            db.execute("INSERT INTO world_reference_rules VALUES('ITEM_REQUIREMENT',261001007,'{\"int\": 10}')")
            for _ in range(2):
                manager.item_requirements(db, None)
            count = db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='ITEM_REQUIREMENT'").fetchone()[0]
            self.assertEqual(count, len(data))
            row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='ITEM_REQUIREMENT' AND rule_id=261001007").fetchone()
            self.assertEqual(json.loads(row[0]), {"int": 10}, "an edited rule is kept")
            row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='ITEM_REQUIREMENT' AND rule_id=261001006").fetchone()
            self.assertEqual(json.loads(row[0]), {"int": 62})

    def test_committed_template_has_the_item_requirements(self):
        data = manager.template_data(Path(__file__).resolve().parents[1] / "data" / "world-template.json")
        rows = {r[1]: json.loads(r[2]) for r in data["tables"]["world_reference_rules"]["rows"] if r[0] == "ITEM_REQUIREMENT"}
        shipped = json.loads(manager.ITEM_REQUIREMENTS.read_text(encoding="utf-8"))["rules"]
        self.assertEqual(rows, {int(k): v for k, v in shipped.items()})


    def test_merchant_bots_are_registered_last_and_insert_once_keeping_edits(self):
        self.assertIn("050-merchant-bots-110", [r[0] for r in self.shipped])
        self.assertIn("049-merchant-bot-premium", [r[0] for r in self.shipped])
        self.assertIn("048-merchant-bot-value", [r[0] for r in self.shipped])
        self.assertIn("047-merchant-bot-tuning", [r[0] for r in self.shipped])
        self.assertIn("046-merchant-bot-stock", [r[0] for r in self.shipped])
        self.assertIn("045-merchant-bots", [r[0] for r in self.shipped])
        rows = manager.merchant_bot_rows()
        ids = [rule_id for rule_id, _ in rows]
        self.assertEqual(len(ids), len(set(ids)), "rule ids are unique")
        with manager.connect(self.save) as db:
            for _ in range(2):
                manager.merchant_bots(db, None)
            count = db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='MERCHANT_BOT'").fetchone()[0]
            self.assertEqual(count, len(rows))
            db.execute("UPDATE world_reference_rules SET data='{\"kind\":\"edited\"}' WHERE table_name='MERCHANT_BOT' AND rule_id=1")
            manager.merchant_bots(db, None)
            row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='MERCHANT_BOT' AND rule_id=1").fetchone()
            self.assertEqual(json.loads(row[0]), {"kind": "edited"})

    def test_merchant_bot_data_has_the_owner_counts_and_valid_adverts(self):
        rules = [json.loads(data) for _, data in manager.merchant_bot_rows()]
        spots = [r for r in rules if r["kind"] == "spot"]
        by_zone = {zone: [s for s in spots if s["zone"] == zone] for zone in (21, 1, 2)}
        self.assertEqual({zone: len(v) for zone, v in by_zone.items()}, {21: 70, 1: 20, 2: 20})
        self.assertTrue(all(s["nation"] == 1 for s in by_zone[1]) and all(s["nation"] == 2 for s in by_zone[2]))
        self.assertEqual({s["nation"] for s in by_zone[21]}, {1, 2})
        spread = {(s["zone"], s["x"], s["z"]) for s in spots}
        self.assertEqual(len(spread), len(spots), "no two bots share a spot")
        adverts = next(r for r in rules if r["kind"] == "adverts")
        for key, texts in adverts.items():
            if key != "kind":
                self.assertTrue(texts and all(len(t) <= 40 and t.isascii() and t.isprintable() for t in texts), key)
        pools = {r["name"]: r for r in rules if r["kind"] == "pool"}
        self.assertEqual([i["id"] for i in pools["fragments"]["items"]], list(range(389160000, 389167000, 1000)))
        self.assertEqual({i["id"] for i in pools["chests"]["items"]}, {379154000, 379155000, 379156000})

    def test_merchant_bot_tuning_rules_follow_the_owner_retune(self):
        rules = [json.loads(data) for _, data in manager.merchant_bot_rows()]
        settings = next(r for r in rules if r["kind"] == "settings")
        self.assertEqual(settings["equipment_grades"], [2, 3])
        self.assertEqual(settings["normal_plus"], [1, 6])
        self.assertEqual(settings["weights"]["equipment"], 3)
        self.assertEqual(settings["max_per_stall"]["equipment"], 3)
        self.assertNotIn("high_plus_bands", settings)
        self.assertEqual(settings["fixed_price_round"], 50000)
        self.assertNotIn("chest_price", settings)
        self.assertNotIn("chest_round", settings)
        pools = {r["name"]: {i["id"]: i for i in r["items"]} for r in rules if r["kind"] == "pool"}
        bands = {379154000: [2000000, 2500000], 379155000: [3500000, 4500000], 379156000: [5500000, 7000000]}
        self.assertEqual({k: v["price"] for k, v in pools["chests"].items()}, bands)
        boss = {379040000, 379041000, 379042000, 379046000, 379047000}
        fixed = {k: v for k, v in pools["materials"].items() if "price" in v}
        self.assertEqual(set(fixed), boss)
        for item in fixed.values():
            self.assertEqual((item["price"], item["min"], item["max"]), ([1000000, 2000000], 1, 3))

    def test_merchant_bot_tuning_migration_replaces_settings_and_pools_and_repeats(self):
        rows = dict(manager.merchant_bot_rows())
        settings = next(i for i, d in rows.items() if json.loads(d)["kind"] == "settings")
        spot = next(i for i, d in rows.items() if json.loads(d)["kind"] == "spot")
        with manager.connect(self.save) as db:
            manager.merchant_bots(db, None)
            old = json.loads(rows[settings])
            old.update(equipment_grades=[3], normal_plus=[0, 6], chest_price=[4000000, 5000000], chest_round=100000)
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='MERCHANT_BOT' AND rule_id=?", (json.dumps(old), settings))
            db.execute("UPDATE world_reference_rules SET data='{\"kind\":\"edited\"}' WHERE table_name='MERCHANT_BOT' AND rule_id=?", (spot,))
            for _ in range(2):
                manager.merchant_bot_tuning(db, None)
            get = lambda rule_id: db.execute("SELECT data FROM world_reference_rules WHERE table_name='MERCHANT_BOT' AND rule_id=?", (rule_id,)).fetchone()[0]
            self.assertEqual(json.loads(get(settings)), json.loads(rows[settings]))
            self.assertEqual(json.loads(get(spot)), {"kind": "edited"})

    def test_merchant_bot_stock_rules_follow_the_owner_retune(self):
        rules = [json.loads(data) for _, data in manager.merchant_bot_rows()]
        settings = next(r for r in rules if r["kind"] == "settings")
        self.assertFalse(settings["respect_shop_rules"])
        self.assertEqual(settings["weights"], {"materials": 5, "scrolls": 3, "equipment": 3, "high_plus": 1, "chests": 1, "fragments": 1, "uniques": 2})
        self.assertEqual(settings["max_per_stall"]["high_plus"], 1)
        self.assertEqual(settings["listings"], [4, 12])
        self.assertEqual(settings["min_price"], 10000)
        pools = {r["name"]: [i["id"] for i in r["items"]] for r in rules if r["kind"] == "pool"}
        self.assertEqual(sorted(pools["scrolls"]), sorted([379221000, 379205000, 379016000, 379021000, 379025000, 379024000,
                                                           379022000, 379030000, 379031000, 379032000, 379033000]))
        self.assertEqual(len(pools["materials"]), len(set(pools["materials"])))
        self.assertTrue(all(379000000 <= i < 390000000 for i in pools["materials"]))

    def test_merchant_bot_stock_migration_updates_only_settings_and_pools_and_repeats(self):
        rows = dict(manager.merchant_bot_rows())
        kinds = {rule_id: json.loads(data)["kind"] for rule_id, data in rows.items()}
        spot = next(i for i, k in kinds.items() if k == "spot")
        settings = next(i for i, k in kinds.items() if k == "settings")
        pool = next(i for i, k in kinds.items() if k == "pool")
        with manager.connect(self.save) as db:
            manager.merchant_bots(db, None)
            old = json.loads(rows[settings])
            old["equipment_grades"] = [1, 2, 3]
            old["respect_shop_rules"] = True
            for key in ("min_price", "min_equipment_level", "chest_price", "chest_round"):
                old.pop(key, None)
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='MERCHANT_BOT' AND rule_id=?", (json.dumps(old), settings))
            db.execute("UPDATE world_reference_rules SET data='{\"kind\":\"pool\",\"name\":\"scrolls\",\"items\":[]}' WHERE table_name='MERCHANT_BOT' AND rule_id=?", (pool,))
            db.execute("UPDATE world_reference_rules SET data='{\"kind\":\"edited\"}' WHERE table_name='MERCHANT_BOT' AND rule_id=?", (spot,))
            for _ in range(2):
                manager.merchant_bot_stock(db, None)
            get = lambda rule_id: db.execute("SELECT data FROM world_reference_rules WHERE table_name='MERCHANT_BOT' AND rule_id=?", (rule_id,)).fetchone()[0]
            self.assertEqual(json.loads(get(settings)), json.loads(rows[settings]))
            self.assertEqual(json.loads(get(pool)), json.loads(rows[pool]))
            self.assertEqual(json.loads(get(spot)), {"kind": "edited"}, "other rows are untouched")
            count = db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='MERCHANT_BOT'").fetchone()[0]
            self.assertEqual(count, len(rows))

    def test_merchant_bot_value_rules_follow_the_owner_retune(self):
        rules = [json.loads(data) for _, data in manager.merchant_bot_rows()]
        settings = next(r for r in rules if r["kind"] == "settings")
        self.assertEqual(settings["min_gear_price"], 100000)
        self.assertEqual(settings["gear_base_price"], [150000, 1000000])
        self.assertEqual(settings["plus_multipliers"], [1.0, 1.5, 2.2, 3.5, 6.0, 10.0])
        self.assertEqual(settings["normal_plus_weights"], [6, 5, 4, 3, 2, 1])
        self.assertEqual(settings["high_plus_weights"], [12, 5, 2, 1])
        self.assertEqual(settings["high_plus_price"], {
            "7": [30000000, 150000000], "8": [80000000, 350000000],
            "9": [200000000, 650000000], "10": [400000000, 999000000]})
        self.assertEqual(settings["advert_minutes"], [20, 40])
        self.assertEqual((settings["weights"]["uniques"], settings["max_per_stall"]["uniques"]), (2, 2))
        pools = {r["name"]: r for r in rules if r["kind"] == "pool"}
        items = pools["uniques"]["items"]
        self.assertEqual(len(items), 85)
        self.assertEqual(len({i["id"] for i in items}), 85)
        for item in items:
            self.assertEqual((item["min"], item["max"]), (1, 1))
            self.assertTrue(0 < item["price"][0] <= item["price"][1] < 2**31)
            self.assertGreaterEqual(item["weight"], 1)
        self.assertLess(min(i["weight"] for i in items), max(i["weight"] for i in items))
        adverts = next(r for r in rules if r["kind"] == "adverts")
        self.assertTrue(adverts["uniques"])
        spots = [r for r in rules if r["kind"] == "spot"]
        self.assertEqual(len(spots), 110)
        self.assertLessEqual(len(spots), 110, "merchant bot ids stay in 9600-9709")

    def test_merchant_bot_value_migration_replaces_rows_adds_spots_keeps_edits_and_repeats(self):
        rows = dict(manager.merchant_bot_rows())
        kinds = {rule_id: json.loads(data)["kind"] for rule_id, data in rows.items()}
        spots = sorted(i for i, k in kinds.items() if k == "spot")
        settings = next(i for i, k in kinds.items() if k == "settings")
        adverts = next(i for i, k in kinds.items() if k == "adverts")
        uniques = next(i for i, d in rows.items() if kinds[i] == "pool" and json.loads(d)["name"] == "uniques")
        with manager.connect(self.save) as db:
            manager.merchant_bots(db, None)
            # An older save: 28 spots, the old settings, no uniques pool.
            db.execute("DELETE FROM world_reference_rules WHERE table_name='MERCHANT_BOT' AND rule_id IN (%s)" % ",".join(str(i) for i in spots[28:] + [uniques]))
            old = json.loads(rows[settings])
            old["high_plus_bands"] = {"2": [100000000, 500000000]}
            old["advert_minutes"] = [8, 15]
            old.pop("high_plus_price")
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='MERCHANT_BOT' AND rule_id=?", (json.dumps(old), settings))
            db.execute("UPDATE world_reference_rules SET data='{\"kind\":\"adverts\"}' WHERE table_name='MERCHANT_BOT' AND rule_id=?", (adverts,))
            db.execute("UPDATE world_reference_rules SET data='{\"kind\":\"edited\"}' WHERE table_name='MERCHANT_BOT' AND rule_id=?", (spots[0],))
            for _ in range(2):
                manager.merchant_bot_value(db, None)
            get = lambda rule_id: db.execute("SELECT data FROM world_reference_rules WHERE table_name='MERCHANT_BOT' AND rule_id=?", (rule_id,)).fetchone()[0]
            for rule_id in (settings, adverts, uniques, spots[28], spots[-1]):
                self.assertEqual(json.loads(get(rule_id)), json.loads(rows[rule_id]))
            self.assertEqual(json.loads(get(spots[0])), {"kind": "edited"}, "edited spots stay")
            count = db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='MERCHANT_BOT'").fetchone()[0]
            self.assertEqual(count, len(rows))

    def test_merchant_bot_110_data_is_spaced_and_nation_balanced(self):
        rules = [json.loads(data) for _, data in manager.merchant_bot_rows()]
        spots = [r for r in rules if r["kind"] == "spot"]
        self.assertEqual(len(spots), 110)
        self.assertEqual(sum(1 for s in spots if s["zone"] == 21 and s["nation"] == 1), 35)
        self.assertEqual(sum(1 for s in spots if s["zone"] == 21 and s["nation"] == 2), 35)
        for i, a in enumerate(spots):
            for b in spots[i + 1:]:
                if a["zone"] == b["zone"]:
                    self.assertGreaterEqual(((a["x"] - b["x"]) ** 2 + (a["z"] - b["z"]) ** 2) ** 0.5, 28)  # compact market: the owner asked for 2.8 m spacing
        settings = next(r for r in rules if r["kind"] == "settings")
        self.assertEqual(settings["advert_minutes"], [20, 40])
        self.assertTrue(all(rule_id < 2000 for rule_id, data in manager.merchant_bot_rows() if json.loads(data)["kind"] == "spot"))

    def test_merchant_bots_110_migration_appends_rows_keeps_edits_and_repeats(self):
        rows = dict(manager.merchant_bot_rows())
        kinds = {rule_id: json.loads(data)["kind"] for rule_id, data in rows.items()}
        spots = sorted(i for i, k in kinds.items() if k == "spot")
        looks = sorted(i for i, k in kinds.items() if k == "look")
        settings = next(i for i, k in kinds.items() if k == "settings")
        get = lambda db, rule_id: db.execute("SELECT data FROM world_reference_rules WHERE table_name='MERCHANT_BOT' AND rule_id=?", (rule_id,)).fetchone()
        with manager.connect(self.save) as db:
            manager.merchant_bots(db, None)
            # A save from before 050: the first 42 spots, the old advert interval.
            db.execute("DELETE FROM world_reference_rules WHERE table_name='MERCHANT_BOT' AND rule_id IN (%s)" % ",".join(str(i) for i in spots[42:]))
            old = json.loads(rows[settings])
            old["advert_minutes"] = [12, 20]
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='MERCHANT_BOT' AND rule_id=?", (json.dumps(old), settings))
            db.execute("UPDATE world_reference_rules SET data='{\"kind\":\"edited\"}' WHERE table_name='MERCHANT_BOT' AND rule_id=?", (spots[0],))
            before = db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='MERCHANT_BOT'").fetchone()[0]
            self.assertEqual(before, len(rows) - 68)
            for _ in range(2):
                manager.merchant_bots_110(db, None)
            self.assertEqual(json.loads(get(db, spots[0])[0]), {"kind": "edited"}, "edited spots stay")
            for rule_id in spots[42:] + looks:
                self.assertEqual(json.loads(get(db, rule_id)[0]), json.loads(rows[rule_id]))
            self.assertEqual(json.loads(get(db, settings)[0])["advert_minutes"], [20, 40])
            self.assertEqual(db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='MERCHANT_BOT'").fetchone()[0], len(rows))
            # An edited interval is not overwritten.
            old["advert_minutes"] = [5, 6]
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='MERCHANT_BOT' AND rule_id=?", (json.dumps(old), settings))
            manager.merchant_bots_110(db, None)
            self.assertEqual(json.loads(get(db, settings)[0])["advert_minutes"], [5, 6])

    def test_shipped_template_carries_the_merchant_bot_rows(self):
        template = manager.template_data(Path(__file__).resolve().parents[1] / "data/world-template.json")["tables"]
        rows = sorted((r[1], r[2]) for r in template["world_reference_rules"]["rows"] if r[0] == "MERCHANT_BOT")
        self.assertEqual(rows, sorted(manager.merchant_bot_rows()))

    def test_merchant_bot_premium_jewellery_is_dearest_and_rarest(self):
        rules = [json.loads(data) for _, data in manager.merchant_bot_rows()]
        items = {i["id"]: i for r in rules if r["kind"] == "pool" and r["name"] == "uniques" for i in r["items"]}
        premium = (330620270, 330150257, 330110255, 330150256, 320310126, 340610107)
        others = [i for k, i in items.items() if k not in premium]
        for item in premium:
            self.assertEqual(items[item]["weight"], 1)
            self.assertGreaterEqual(items[item]["price"][0], 250000000)
            self.assertGreaterEqual(items[item]["price"][0], max(i["price"][1] for i in others))
        self.assertEqual(items[330620270]["price"], [700000000, 900000000])
        with manager.connect(self.save) as db:
            manager.merchant_bots(db, None)
            db.execute("UPDATE world_reference_rules SET data='{\"kind\":\"pool\",\"name\":\"uniques\",\"items\":[]}' WHERE table_name='MERCHANT_BOT' AND rule_id=2004")
            for _ in range(2):
                manager.merchant_bot_premium(db, None)
            row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='MERCHANT_BOT' AND rule_id=2004").fetchone()[0]
            self.assertEqual(len(json.loads(row)["items"]), 85)

    def test_committed_template_has_the_merchant_bot_rows(self):
        data = manager.template_data(Path(__file__).resolve().parents[1] / "data" / "world-template.json")
        rows = {r[1]: r[2] for r in data["tables"]["world_reference_rules"]["rows"] if r[0] == "MERCHANT_BOT"}
        self.assertEqual({k: json.loads(v) for k, v in rows.items()}, {k: json.loads(v) for k, v in manager.merchant_bot_rows()})


    def test_burning_skeleton_spots_widen_once_and_keep_edits(self):
        first, second = manager.BURNING_SKELETON_SPOTS
        with manager.connect(self.save) as db:
            db.execute("DELETE FROM world_reference_rules WHERE table_name='HUNT_BOT'")
            for rule_id, radius in ((first, 35), (second, 41)):
                db.execute("INSERT INTO world_reference_rules VALUES('HUNT_BOT',?,?)",
                           (rule_id, json.dumps({"kind": "area", "radius": radius})))
            for _ in range(2):
                manager.burning_skeleton_spots(db, None)
            rows = {r[0]: json.loads(r[1]) for r in db.execute(
                "SELECT rule_id,data FROM world_reference_rules WHERE table_name='HUNT_BOT'")}
        self.assertEqual((rows[first]["radius"], rows[first]["quest"]), (68, True))
        self.assertEqual(rows[second]["radius"], 41, "an owner edit stays")
        self.assertEqual(rows[manager.BURNING_SKELETON_NEW_SPOT]["protos"], [3651])
        self.assertEqual(len(rows), 3)

    def test_eslant_spots_open_later_once_and_keep_edits(self):
        shipped = {rule: json.loads(data).get("level") for rule, data in manager.hunt_bot_rows()}
        with manager.connect(self.save) as db:
            def level(rule):
                return json.loads(db.execute(
                    "SELECT data FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id=?",
                    (rule,)).fetchone()[0])["level"]

            def put(rule, band):
                db.execute("INSERT OR REPLACE INTO world_reference_rules VALUES('HUNT_BOT',?,?)",
                           (rule, json.dumps({"kind": "area", "level": band})))

            for rule, old in manager.ESLANT_SPOT_LEVELS.items():
                self.assertNotEqual(shipped[rule], old)
                put(rule, old)
            put(1572, [61, 69])
            for _ in range(2):
                manager.eslant_spot_levels(db, None)
            for rule in manager.ESLANT_SPOT_LEVELS:
                self.assertEqual(level(rule), [61, 69] if rule == 1572 else shipped[rule])

    def test_lard_orc_spots_widen_once_and_keep_edits(self):
        first, second = manager.LARD_ORC_SPOTS
        with manager.connect(self.save) as db:
            db.execute("DELETE FROM world_reference_rules WHERE table_name='HUNT_BOT'")
            for rule_id, radius in ((first, 30), (second, 41)):
                db.execute("INSERT INTO world_reference_rules VALUES('HUNT_BOT',?,?)",
                           (rule_id, json.dumps({"kind": "area", "radius": radius})))
            for _ in range(2):
                manager.lard_orc_spots(db, None)
            rows = {r[0]: json.loads(r[1]) for r in db.execute(
                "SELECT rule_id,data FROM world_reference_rules WHERE table_name='HUNT_BOT'")}
        self.assertEqual(rows[first]["radius"], 58)
        self.assertEqual(rows[second]["radius"], 41, "an owner edit stays")

    def test_scorpion_side_gets_the_upgrades_of_the_other_uniques_once(self):
        first = manager.SCORPION_FIRST_RULE
        with manager.connect(self.save) as db:
            db.execute("DELETE FROM world_reference_rules WHERE table_name='ITEM_UPGRADE' AND rule_id>=? AND rule_id<?",
                       (first, first + len(manager.SCORPION_UPGRADES)))
            db.execute("DROP TABLE world_upgrade_item_types")
            db.execute("CREATE TABLE world_upgrade_item_types(item_id INTEGER PRIMARY KEY,item_class,item_ext)")
            db.execute("INSERT INTO world_upgrade_item_types VALUES(?,0,8)", (manager.SCORPION_SIDE,))
            db.execute("INSERT INTO world_reference_rules VALUES('ITEM_UPGRADE',?,'{}')", (first + 1,))
            for _ in range(2):
                manager.scorpion_side_upgrades(db, None)
            rows = [json.loads(r[0]) for r in db.execute(
                "SELECT data FROM world_reference_rules WHERE table_name='ITEM_UPGRADE' AND rule_id>=? ORDER BY rule_id LIMIT ?",
                (first, len(manager.SCORPION_UPGRADES)))]
            kind = db.execute("SELECT item_class FROM world_upgrade_item_types WHERE item_id=?",
                              (manager.SCORPION_SIDE,)).fetchone()[0]
        self.assertEqual(kind, 3)
        self.assertEqual((rows[0]["nGiveItem"], rows[0]["nGenRate"], rows[0]["strNote"]), ("6", "10000", "(+0 -> +1)"))
        self.assertEqual(rows[1], {}, "an existing row stays")
        self.assertEqual((rows[10]["nOriginItem"], rows[10]["nGenRate"], rows[10]["strNote"]),
                         ("50269", "100", "(+9 -> +10)"))

    def test_hunt_bots_are_registered_last_insert_once_and_keep_edits(self):
        names = [r for r, _ in self.shipped]
        self.assertEqual(names[names.index("053-merchant-bot-spots"):],
                         ["053-merchant-bot-spots", "054-hunt-bots-lives",
                          "055-hunt-bots-natural", "056-natural-economy", "057-natural-quests",
                          "058-natural-clans", "059-natural-builds",
                          "060-hunt-bots-quick-revive", "061-hunt-bot-varied-names",
                          "062-natural-spots", "063-owner-spots", "064-split-spots",
                          "065-natural-classes", "066-party-spots", "067-death-knight-spots",
                          "068-keilan-hp", "069-merchant-adverts-varied",
                          "070-quest-spots", "071-kecoon-ring-owner-rates", "072-burning-skeleton-group",
                          "073-burning-skeleton-spots", "074-lard-orc-spots",
                          "075-scorpion-side-upgrades", "076-high-class-drops",
                          "077-eslant-spot-levels", "078-blessed-scroll-drops"])
        rows = manager.hunt_bot_rows()
        ids = [rule_id for rule_id, _ in rows]
        self.assertEqual(len(ids), len(set(ids)), "rule ids are unique")
        with manager.connect(self.save) as db:
            for _ in range(2):
                manager.hunt_bots(db, None)
            count = db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='HUNT_BOT'").fetchone()[0]
            self.assertEqual(count, len(rows))
            db.execute("UPDATE world_reference_rules SET data='{\"kind\":\"edited\"}' WHERE table_name='HUNT_BOT' AND rule_id=1")
            manager.hunt_bots(db, None)
            row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id=1").fetchone()
            self.assertEqual(json.loads(row[0]), {"kind": "edited"})

    def test_natural_spots_area_is_added_once(self):
        with manager.connect(self.save) as db:
            for _ in range(2):
                manager.natural_spots(db, None)
            rows = [json.loads(r[0]) for r in db.execute(
                "SELECT data FROM world_reference_rules WHERE table_name='HUNT_BOT' ORDER BY rule_id")]
            # The spots of 062 and 063 are replaced by migration 064's (marked removed, never
            # inserted); what is inserted now are the new spots, the Skeleton champions among them.
            self.assertTrue(all(r["kind"] == "area" for r in rows))
            self.assertIn([1103], [r["protos"] for r in rows])
            self.assertEqual(len(rows), sum(1 for i, _ in manager.hunt_bot_rows() if 1050 <= i < 2000))
            self.assertEqual(len({r["name"] for r in rows}), len(rows), "area names are unique")

    def test_owner_spots_migration_removes_changes_and_adds_once_and_keeps_edits(self):
        plan = json.loads(manager.HUNT_OWNER_063.read_text(encoding="utf-8"))
        areas = [r for r in json.loads(manager.HUNT_BOTS.read_text(encoding="utf-8"))["rules"] if r["kind"] == "area"]
        base = manager.HUNT_BOT_BASES["area"]
        self.assertEqual(len(plan["removed"]), 101)
        self.assertEqual(len(plan["levels"]), 83)
        # Migration 064 marks the spots it replaced as removed and appends the new ones.
        added = sum(1 for a in areas[271:] if not a.get("removed"))
        self.assertGreater(added, 0)
        areas_063 = areas[:271]
        self.assertEqual(sum(1 for a in areas_063 if a.get("removed") and base + areas_063.index(a) in plan["removed"]), 101)
        self.assertEqual(sum(1 for a in areas_063 if a.get("min_party") == 6), 17 + 24)
        # The state before the migration: removed rows present, old bands, no min_party.
        def old(index):
            rule = dict(areas[index])
            rule.pop("removed", None)
            rule.pop("min_party", None)
            if str(base + index) in plan["levels"]:
                rule["level"] = plan["levels"][str(base + index)]
            return rule
        changed = int(next(iter(plan["levels"])))
        edited = plan["removed"][0]
        with manager.connect(self.save) as db:
            db.execute("DELETE FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id>=?", (base,))
            for index in range(247):
                db.execute("INSERT INTO world_reference_rules VALUES('HUNT_BOT',?,?)",
                           (base + index, json.dumps(old(index), sort_keys=True)))
            kept = dict(old(edited - base), x=1)
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='HUNT_BOT' AND rule_id=?",
                       (json.dumps(kept, sort_keys=True), edited))
            for _ in range(2):
                manager.owner_spots(db, None)
            rows = {r[0]: json.loads(r[1]) for r in db.execute(
                "SELECT rule_id,data FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id>=? AND rule_id<?",
                (base, manager.HUNT_BOT_BASES["route"]))}
            for rule_id in plan["removed"]:
                if rule_id != edited:
                    self.assertNotIn(rule_id, rows)
            self.assertEqual(rows[edited], kept, "an edited row is not removed")
            # The spots migration 064 replaces are left to it (their bands and the 24 Eslant
            # spots come through the new rows), the others get the owner's changes now.
            replaced = {int(p) for p in json.loads(manager.HUNT_SPLIT_064.read_text(encoding="utf-8"))["parents"]}
            self.assertEqual(rows[changed]["level"], old(changed - base)["level"] if changed in replaced
                             else areas[changed - base]["level"])
            self.assertEqual([r for r in rows if 1247 <= r < 1271], [])
            self.assertEqual(len(rows), 247 - 101 + 1 + added)
        # A fresh database gets the final rows without the removed ones.
        ids = [rule_id for rule_id, _ in manager.hunt_bot_rows() if base <= rule_id < 2000]
        self.assertEqual(len(ids), sum(1 for a in areas if not a.get("removed")))

    def _split_plan(self):
        plan = {int(k): v for k, v in json.loads(manager.HUNT_SPLIT_064.read_text(encoding="utf-8"))["parents"].items()}
        areas = [r for r in json.loads(manager.HUNT_BOTS.read_text(encoding="utf-8"))["rules"] if r["kind"] == "area"]
        return plan, areas, manager.HUNT_BOT_BASES["area"]

    def test_split_spots_data_keeps_bands_hunters_and_unique_names(self):
        plan, areas, base = self._split_plan()
        self.assertEqual(len(plan), 170)
        children = [c for ids in plan.values() for c in ids]
        self.assertEqual(sorted(children), list(range(base + 271, base + 271 + len(children))), "new rows are appended in order")
        names = set()
        moved = json.loads(manager.HUNT_PARTY_066.read_text(encoding="utf-8"))["hunters"]
        all_old, all_new = [0, 0], [0, 0]
        for parent, ids in plan.items():
            old = areas[parent - base]
            self.assertTrue(old["removed"], "a replaced spot keeps its number but is removed")
            self.assertTrue(ids, "every replaced spot leaves at least one spot")
            total = [0, 0]
            for child in ids:
                new = areas[child - base]
                # (Migration 066 later removes some small spots and asks a party of four from
                # level 40: those rows differ from the parent in that one way.)
                # Migration 077 later raises the level band of some Eslant spots.
                self.assertEqual(manager.ESLANT_SPOT_LEVELS.get(child, new["level"]), old["level"], new["name"])
                for key in ("zone", "nation", "protos"):
                    self.assertEqual(new.get(key), old.get(key), (new["name"], key))
                self.assertIn(new.get("min_party", 1), (old.get("min_party", 1), 4))
                self.assertGreaterEqual(new["radius"], 10)
                self.assertLessEqual(sum(new["hunters"]), 10)
                if new.get("natural"):
                    self.assertEqual(new["hunters"], [0, 0])
                else:
                    self.assertGreater(sum(new["hunters"]), 0, "a spot without hunters is natural-only")
                self.assertNotIn(new["name"], names)
                self.assertFalse({";", "|"} & set(new["name"]))
                names.add(new["name"])
                hunters = moved.get(str(child), new["hunters"])
                total = [total[0] + hunters[0], total[1] + hunters[1]]
            all_old = [x + y for x, y in zip(all_old, old["hunters"])]
            all_new = [x + y for x, y in zip(all_new, total)]
        # Hunters never outnumber a spot's monsters, so some move to other spots of the zone:
        # only the totals are kept.
        self.assertEqual(all_new, all_old)

    def test_split_spots_migration_replaces_untouched_spots_once_and_keeps_edits(self):
        plan, areas, base = self._split_plan()
        owner = json.loads(manager.HUNT_OWNER_063.read_text(encoding="utf-8"))
        parents = sorted(plan)
        edited, deleted, banded = parents[0], parents[1], next(p for p in parents if str(p) in owner["levels"])
        stale = parents[2]

        def shipped(parent):
            return {k: v for k, v in areas[parent - base].items() if k != "removed"}
        with manager.connect(self.save) as db:
            for parent in parents:
                row = shipped(parent)
                if parent == edited:
                    row["x"] += 1
                if parent == banded:
                    row["level"] = owner["levels"][str(parent)]  # a save from before migration 063
                if parent != deleted:
                    db.execute("INSERT INTO world_reference_rules VALUES('HUNT_BOT',?,?)",
                               (parent, json.dumps(row, sort_keys=True)))
            # A save that already holds the new rows of a spot the owner edited (older upgrade).
            for child in plan[edited][:1]:
                db.execute("INSERT INTO world_reference_rules VALUES('HUNT_BOT',?,?)",
                           (child, json.dumps(areas[child - base], sort_keys=True)))
            for _ in range(2):
                manager.split_spots(db, None)
            rows = {r[0]: json.loads(r[1]) for r in db.execute(
                "SELECT rule_id,data FROM world_reference_rules WHERE table_name='HUNT_BOT'")}
            for parent in parents:
                if parent == edited:
                    self.assertEqual(rows[parent]["x"], shipped(parent)["x"] + 1, "an edited spot stays")
                    self.assertFalse([c for c in plan[parent] if c in rows], "and gets no new spots")
                elif parent == deleted:
                    self.assertNotIn(parent, rows)
                    self.assertFalse([c for c in plan[parent] if c in rows], "a spot the owner deleted stays gone")
                else:
                    self.assertNotIn(parent, rows)
                    for child in plan[parent]:
                        if areas[child - base].get("removed"):
                            self.assertNotIn(child, rows)  # migration 066's spots are never inserted
                            continue
                        self.assertEqual(rows[child], areas[child - base])
            self.assertIn(banded, parents)
            kept = lambda p: [c for c in plan[p] if not areas[c - base].get("removed")]
            self.assertTrue(all(c in rows for c in kept(banded)) and all(c in rows for c in kept(stale)))
            total = db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='HUNT_BOT'").fetchone()[0]
            self.assertEqual(total, 1 + sum(len(kept(p)) for p in parents if p not in (edited, deleted)))

    def test_split_spots_replaces_the_rows_of_a_save_from_before_migration_051_and_053(self):
        plan, areas, base = self._split_plan()
        for path in (manager.HUNT_BOTS_051, manager.HUNT_BOTS_053):
            old = [r for r in json.loads(path.read_text(encoding="utf-8"))["rules"] if r["kind"] == "area"]
            with manager.connect(self.save) as db:
                db.execute("DELETE FROM world_reference_rules WHERE table_name='HUNT_BOT'")
                for index, rule in enumerate(old):
                    db.execute("INSERT INTO world_reference_rules VALUES('HUNT_BOT',?,?)",
                               (base + index, json.dumps(rule, sort_keys=True)))
                manager.owner_spots(db, None)
                for _ in range(2):
                    manager.split_spots(db, None)
                ids = sorted(r[0] for r in db.execute(
                    "SELECT rule_id FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id>=? AND rule_id<?",
                    (base, manager.HUNT_UNCOVERED_FIRST)))
                stale = [i for i in ids if i < base + 271]
                self.assertEqual(stale, [], f"stale spots of {path.name} remain")
                self.assertEqual(ids, sorted(c for v in plan.values() for c in v if not areas[c - base].get("removed")))

    def test_split_spots_fresh_database_has_only_the_new_spots_and_the_migration_changes_nothing(self):
        plan, areas, base = self._split_plan()
        with manager.connect(self.save) as db:
            manager.hunt_bots(db, None)
            before = db.execute("SELECT rule_id,data FROM world_reference_rules WHERE table_name='HUNT_BOT' ORDER BY rule_id").fetchall()
            for _ in range(2):
                manager.split_spots(db, None)
            after = db.execute("SELECT rule_id,data FROM world_reference_rules WHERE table_name='HUNT_BOT' ORDER BY rule_id").fetchall()
        self.assertEqual(before, after)
        ids = [r for r, _ in after if base <= r < manager.HUNT_UNCOVERED_FIRST]
        self.assertEqual(ids, sorted(c for v in plan.values() for c in v if not areas[c - base].get("removed")))

    def test_death_knight_spots_are_added_once_keep_edits_and_leave_earlier_ids(self):
        areas = [r for r in json.loads(manager.HUNT_BOTS.read_text(encoding="utf-8"))["rules"] if r["kind"] == "area"]
        first = manager.HUNT_UNCOVERED_FIRST
        new = areas[first - manager.HUNT_BOT_BASES["area"]:][:3]
        self.assertEqual([r["name"] for r in new], ["Luferson Death Knight 2", "Luferson Death Knight 3", "Luferson Death Knight 4"])
        self.assertEqual(len({r["name"] for r in areas if not r.get("removed")}),
                         sum(1 for r in areas if not r.get("removed")), "live names are unique")
        for rule in new:
            self.assertTrue(rule["natural"] and rule["hunters"] == [0, 0] and not rule.get("removed"))
            self.assertEqual(rule["nation"], {1: 1, 2: 2, 21: 0, 11: 1, 12: 2}[rule["zone"]])
            self.assertEqual(rule.get("min_party", 1) >= 4, rule["level"][0] >= 40, rule["name"])
        with manager.connect(self.save) as db:
            manager.hunt_bots(db, None)
            db.execute("DELETE FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id>=?", (first,))
            for _ in range(2):
                manager.death_knight_spots(db, None)
            rows = db.execute("SELECT rule_id,data FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id>=? AND rule_id<?",
                              (first, manager.HUNT_BOT_BASES["route"])).fetchall()
            self.assertEqual([r for r, _ in rows], list(range(first, first + 3)))
            db.execute("UPDATE world_reference_rules SET data='{\"kind\":\"edited\"}' WHERE table_name='HUNT_BOT' AND rule_id=?", (first,))
            manager.death_knight_spots(db, None)
            self.assertEqual(db.execute("SELECT data FROM world_reference_rules WHERE rule_id=? AND table_name='HUNT_BOT'", (first,)).fetchone()[0],
                             '{"kind":"edited"}')

    def test_keilan_hp_is_corrected_once_and_keeps_edits(self):
        with manager.connect(self.save) as db:
            db.execute("DELETE FROM world_reference_rules WHERE table_name='MONSTER_TEMPLATE' AND rule_id=256")
            db.execute("INSERT INTO world_reference_rules VALUES('MONSTER_TEMPLATE',256,?)",
                       (json.dumps({"prototype": 256, "level": 40, "hp": 13420, "name": "Keilan"}),))
            for _ in range(2):
                manager.keilan_hp(db, None)
            hp = lambda: json.loads(db.execute("SELECT data FROM world_reference_rules WHERE table_name='MONSTER_TEMPLATE' AND rule_id=256").fetchone()[0])["hp"]
            self.assertEqual(hp(), 1610)
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='MONSTER_TEMPLATE' AND rule_id=256",
                       (json.dumps({"prototype": 256, "hp": 5000}),))
            manager.keilan_hp(db, None)
            self.assertEqual(hp(), 5000)

    def _party_plan(self):
        plan = json.loads(manager.HUNT_PARTY_066.read_text(encoding="utf-8"))
        areas = [r for r in json.loads(manager.HUNT_BOTS.read_text(encoding="utf-8"))["rules"] if r["kind"] == "area"]
        return plan, areas, manager.HUNT_BOT_BASES["area"]

    def _party_old(self, plan, areas, base, rule_id):
        old = {k: v for k, v in areas[rule_id - base].items() if k != "removed"}
        if rule_id in plan["party4"]:
            old.pop("min_party")
        if str(rule_id) in plan["hunters"]:
            old["hunters"] = plan["hunters"][str(rule_id)]
        return old

    def test_party_spots_data_needs_four_from_level_40_and_removes_the_small_spots(self):
        plan, areas, base = self._party_plan()
        self.assertEqual(len(plan["removed"]), 34)
        for rule_id in plan["removed"]:
            self.assertTrue(areas[rule_id - base]["removed"])
        for index, area in enumerate(areas):
            if not area.get("removed") and area["level"][0] >= 40:
                self.assertGreaterEqual(area.get("min_party", 1), 4, area["name"])
        for rule_id in plan["party4"]:
            self.assertEqual(areas[rule_id - base]["min_party"], 4)
        # Seeded head counts survive the removal.
        moved = sum(sum(areas[i - base]["hunters"]) for i in plan["removed"])
        gained = sum(sum(areas[int(i) - base]["hunters"]) - sum(old) for i, old in plan["hunters"].items())
        self.assertEqual(moved, gained)

    def test_no_spot_holds_more_seeded_hunters_than_monsters_and_none_holds_two_or_fewer(self):
        data = manager.template_data(Path(__file__).resolve().parents[1] / "data" / "world-template.json")
        table = data["tables"]["world_spawns"]
        col = {name: index for index, name in enumerate(table["columns"])}
        spawns = [r for r in table["rows"]
                  if r[col["monster"]] == 1 and r[col["kind"]] == 0 and r[col["regen_type"]] == 0
                  and r[col["respawn_ms"]] <= 120000]
        _, areas, base = self._party_plan()
        for rule in areas:
            if rule.get("removed"):
                continue
            inside = 0
            for r in spawns:
                if r[col["zone"]] != rule["zone"] or r[col["prototype"]] not in rule["protos"]:
                    continue
                x = (r[col["x0"]] + r[col["x1"]]) / 20
                z = (r[col["z0"]] + r[col["z1"]]) / 20
                if ((x - rule["x"]) ** 2 + (z - rule["z"]) ** 2) ** 0.5 <= rule["radius"]:
                    inside += 1
            self.assertGreater(inside, 2, rule["name"])
            self.assertLessEqual(sum(rule["hunters"]), inside, rule["name"])

    def test_party_spots_migration_updates_untouched_rows_once_and_keeps_edits(self):
        plan, areas, base = self._party_plan()
        edited_removed, edited_party = plan["removed"][0], plan["party4"][0]
        with manager.connect(self.save) as db:
            db.execute("DELETE FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id>=?", (base,))
            ids = set(plan["removed"]) | set(plan["party4"]) | {int(i) for i in plan["hunters"]}
            for rule_id in ids:
                row = self._party_old(plan, areas, base, rule_id)
                if rule_id in (edited_removed, edited_party):
                    row["x"] += 1
                db.execute("INSERT INTO world_reference_rules VALUES('HUNT_BOT',?,?)",
                           (rule_id, json.dumps(row, sort_keys=True)))
            for _ in range(2):
                manager.party_spots(db, None)
            rows = {r[0]: json.loads(r[1]) for r in db.execute(
                "SELECT rule_id,data FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id>=?", (base,))}
            for rule_id in plan["removed"]:
                self.assertEqual(rule_id in rows, rule_id == edited_removed)
            for rule_id in set(plan["party4"]) | {int(i) for i in plan["hunters"]}:
                if rule_id == edited_party:
                    self.assertEqual(rows[rule_id]["x"], areas[rule_id - base]["x"] + 1)
                    self.assertNotEqual(rows[rule_id].get("min_party"), 4)
                else:
                    self.assertEqual(rows[rule_id], areas[rule_id - base])

    def test_party_spots_fresh_database_already_holds_the_final_rows(self):
        plan, areas, base = self._party_plan()
        with manager.connect(self.save) as db:
            manager.hunt_bots(db, None)
            before = db.execute("SELECT rule_id,data FROM world_reference_rules WHERE table_name='HUNT_BOT' ORDER BY rule_id").fetchall()
            for _ in range(2):
                manager.party_spots(db, None)
            after = db.execute("SELECT rule_id,data FROM world_reference_rules WHERE table_name='HUNT_BOT' ORDER BY rule_id").fetchall()
        self.assertEqual(before, after)
        ids = {r for r, _ in after}
        self.assertFalse(ids & set(plan["removed"]))

    def test_natural_classes_reweights_looks_and_deletes_low_level_bots_once(self):
        old = manager.NATURAL_LOOK_WEIGHTS_OLD
        shipped = {i: json.loads(d) for i, d in manager.hunt_bot_rows() if 3000 <= i < 4000 and json.loads(d)["kind"] == "look"}
        self.assertEqual(set(shipped), set(old))
        for nation in (1, 2):
            share = {}
            for rule in shipped.values():
                if rule["nation"] == nation:
                    share[rule["job"]] = share.get(rule["job"], 0) + rule["weight"]
            self.assertEqual(share, {1: 25, 2: 33, 3: 23, 4: 19}, "the owner target per nation")
        with manager.connect(self.save) as db:
            for rule_id, weight in old.items():
                db.execute("INSERT INTO world_reference_rules VALUES('HUNT_BOT',?,?)",
                           (rule_id, json.dumps(dict(shipped[rule_id], weight=weight), sort_keys=True)))
            # A locally edited row stays.
            edited = dict(shipped[3001], weight=7)
            db.execute("UPDATE world_reference_rules SET data=? WHERE rule_id=3001", (json.dumps(edited, sort_keys=True),))
            db.executescript("""
                CREATE TABLE natural_bots (name TEXT PRIMARY KEY COLLATE NOCASE, job INTEGER, level INTEGER);
                CREATE TABLE natural_bot_items (name TEXT COLLATE NOCASE, slot INTEGER);
                CREATE TABLE natural_bot_inn (name TEXT COLLATE NOCASE, slot INTEGER);
                CREATE TABLE natural_bot_quests (name TEXT COLLATE NOCASE, quest INTEGER);
                CREATE TABLE natural_bot_pals (a TEXT COLLATE NOCASE, b TEXT COLLATE NOCASE, seconds INTEGER);
                CREATE TABLE natural_bot_clans (name TEXT PRIMARY KEY COLLATE NOCASE, clan_id INTEGER, fame INTEGER);
                CREATE TABLE clans (id INTEGER PRIMARY KEY, name TEXT);
                CREATE TABLE clan_members (account TEXT, slot INTEGER, clan_id INTEGER, fame INTEGER);
                CREATE TABLE character_friends (owner TEXT, friend TEXT COLLATE NOCASE);
                INSERT INTO natural_bots VALUES ('Low1',1,5),('Low2',2,19),('Mid',3,20),('High',4,45),('Aide',1,30);
                INSERT INTO natural_bot_items VALUES ('Low1',0),('Mid',0);
                INSERT INTO natural_bot_inn VALUES ('Low2',0);
                INSERT INTO natural_bot_quests VALUES ('Low1',9),('High',9);
                INSERT INTO natural_bot_pals VALUES ('low1','mid',5),('high','mid',5);
                INSERT INTO clans VALUES (1,'Alone'),(2,'Led'),(3,'Players');
                -- Clan 1 ends with Low1; clan 2 passes the lead from Low2 to the assistant Aide;
                -- clan 3 keeps a player when its last bot goes.
                INSERT INTO natural_bot_clans VALUES ('Low1',1,1),('Low2',2,1),('Aide',2,2),('High',2,4),('Mid',3,1);
                INSERT INTO clan_members VALUES ('acct',0,3,2);
                INSERT INTO character_friends VALUES ('acct','low1'),('acct','High');
            """)
            for _ in range(2):
                manager.natural_classes(db, None)
            self.assertEqual([r[0] for r in db.execute("SELECT name FROM natural_bots ORDER BY name")], ["Aide", "High", "Mid"])
            self.assertEqual(db.execute("SELECT count(*) FROM natural_bot_items WHERE name='Low1'").fetchone()[0], 0)
            self.assertEqual(db.execute("SELECT count(*) FROM natural_bot_items").fetchone()[0], 1)
            self.assertEqual(db.execute("SELECT count(*) FROM natural_bot_inn").fetchone()[0], 0)
            self.assertEqual([r[0] for r in db.execute("SELECT quest FROM natural_bot_quests")], [9])
            self.assertEqual([tuple(r) for r in db.execute("SELECT a,b FROM natural_bot_pals")], [("high", "mid")])
            self.assertEqual([r[0] for r in db.execute("SELECT id FROM clans ORDER BY id")], [2, 3])
            self.assertEqual({r[0]: r[1] for r in db.execute("SELECT name,fame FROM natural_bot_clans")},
                             {"Aide": 1, "High": 4, "Mid": 1})
            self.assertEqual([r[0] for r in db.execute("SELECT friend FROM character_friends")], ["High"])
            rows = {r[0]: json.loads(r[1]) for r in db.execute(
                "SELECT rule_id,data FROM world_reference_rules WHERE table_name='HUNT_BOT' ORDER BY rule_id")}
            self.assertEqual(rows[3000]["weight"], 25)
            self.assertEqual(rows[3001], edited, "an edited look row stays")
            self.assertEqual(rows[3013]["weight"], 7)

    def test_natural_classes_on_a_fresh_database_without_natural_tables(self):
        with manager.connect(self.save) as db:
            manager.hunt_bots(db, None)
            manager.natural_classes(db, None)
            manager.natural_classes(db, None)
            self.assertEqual(db.execute(
                "SELECT data FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id=3000").fetchone()[0],
                dict(manager.hunt_bot_rows())[3000])

    def test_natural_migration_adds_the_spots_column_to_an_older_table(self):
        with manager.connect(self.save) as db:
            db.execute("CREATE TABLE natural_bots (name TEXT PRIMARY KEY, level INTEGER)")
            db.execute("INSERT INTO natural_bots VALUES ('Tester', 5)")
            for _ in range(2):
                manager.hunt_bots_natural(db, None)
            row = db.execute("SELECT level, spots FROM natural_bots").fetchone()
            self.assertEqual(tuple(row), (5, ""))

    def test_natural_economy_migration_adds_columns_and_the_inn_and_is_repeatable(self):
        with manager.connect(self.save) as db:
            db.execute("CREATE TABLE natural_bots (name TEXT PRIMARY KEY, level INTEGER)")
            db.execute("INSERT INTO natural_bots VALUES ('Tester', 5)")
            for _ in range(2):
                manager.hunt_bots_natural_economy(db, None)
            row = db.execute("SELECT level, stall_until, stall_prices FROM natural_bots").fetchone()
            self.assertEqual(tuple(row), (5, 0, ""))
            db.execute("INSERT INTO natural_bot_inn VALUES ('Tester', 191, 1, 1, 1, 0)")
            with self.assertRaises(sqlite3.IntegrityError):
                db.execute("INSERT INTO natural_bot_inn VALUES ('Tester', 192, 1, 1, 1, 0)")

    def test_natural_quests_migration_creates_the_table_and_is_repeatable(self):
        with manager.connect(self.save) as db:
            for _ in range(2):
                manager.hunt_bots_natural_quests(db, None)
            db.execute("INSERT INTO natural_bot_quests VALUES ('Tester', 101, 1, 2, 0, 0, 0)")
            with self.assertRaises(sqlite3.IntegrityError):
                db.execute("INSERT INTO natural_bot_quests VALUES ('Tester', 101, 2, 0, 0, 0, 0)")
            with self.assertRaises(sqlite3.IntegrityError):
                db.execute("INSERT INTO natural_bot_quests VALUES ('Tester', 102, 3, 0, 0, 0, 0)")

    def test_natural_clans_migration_creates_the_tables_and_is_repeatable(self):
        with manager.connect(self.save) as db:
            for _ in range(2):
                manager.hunt_bots_natural_clans(db, None)
            db.execute("INSERT INTO natural_bot_clans VALUES ('Tester', 7, 1)")
            with self.assertRaises(sqlite3.IntegrityError):
                db.execute("INSERT INTO natural_bot_clans VALUES ('tester', 8, 1)")
            with self.assertRaises(sqlite3.IntegrityError):
                db.execute("INSERT INTO natural_bot_clans VALUES ('Other', 7, 3)")
            db.execute("INSERT INTO natural_bot_pals VALUES ('A', 'B', 60)")

    def test_varied_names_migration_preserves_rosters_and_linked_progress(self):
        with manager.connect(self.save) as db:
            old = json.loads(manager.HUNT_NAMES_060.read_text(encoding="utf-8"))
            db.execute("INSERT INTO world_reference_rules VALUES ('HUNT_BOT',6000,?)", (json.dumps(old),))
            db.execute("CREATE TABLE hunt_bots (name TEXT PRIMARY KEY COLLATE NOCASE, level INTEGER)")
            db.execute("CREATE TABLE natural_bots (name TEXT PRIMARY KEY COLLATE NOCASE, level INTEGER)")
            db.execute("CREATE TABLE natural_bot_items (name TEXT PRIMARY KEY COLLATE NOCASE, item INTEGER)")
            db.execute("CREATE TABLE natural_bot_inn (name TEXT PRIMARY KEY COLLATE NOCASE, item INTEGER)")
            db.execute("CREATE TABLE natural_bot_quests (name TEXT PRIMARY KEY COLLATE NOCASE, quest INTEGER)")
            db.execute("CREATE TABLE natural_bot_clans (name TEXT PRIMARY KEY COLLATE NOCASE, clan_id INTEGER)")
            db.execute("CREATE TABLE natural_bot_pals (a TEXT COLLATE NOCASE,b TEXT COLLATE NOCASE,seconds INTEGER, PRIMARY KEY(a,b))")
            db.execute("CREATE TABLE lobby_characters (name TEXT PRIMARY KEY COLLATE NOCASE)")
            db.execute("CREATE TABLE character_friends (friend TEXT PRIMARY KEY COLLATE NOCASE)")
            db.execute("INSERT INTO lobby_characters VALUES ('Nox')")
            old_names = [f"Emre{i:02}" for i in range(12)]
            for i, name in enumerate(old_names):
                db.execute("INSERT INTO natural_bots VALUES (?,?)", (name, i+1))
                for table, value in (("natural_bot_items", 99), ("natural_bot_inn", 88),
                                     ("natural_bot_quests", 101), ("natural_bot_clans", 7)):
                    db.execute(f"INSERT INTO {table} VALUES (?,?)", (name, value))
                db.execute("INSERT INTO character_friends VALUES (?)", (name,))
            db.execute("INSERT INTO natural_bot_pals VALUES ('emre00','emre01',90)")
            db.execute("INSERT INTO hunt_bots VALUES ('KralDeniz',44)")
            manager.hunt_bots_varied_names(db, None)
            rows = db.execute("SELECT name,level FROM natural_bots ORDER BY level").fetchall()
            self.assertGreater(sum(name != old_names[i] for i, (name, _) in enumerate(rows)), 0)
            self.assertEqual([level for _, level in rows], list(range(1,13)))
            new_names = {name.lower() for name, _ in rows}
            self.assertNotIn("nox", new_names)
            self.assertTrue(all(name.isascii() and name[0].isalpha() and 4 <= len(name) <= 20
                                for name in new_names))
            for table in ("natural_bot_items","natural_bot_inn","natural_bot_quests","natural_bot_clans"):
                self.assertEqual({row[0].lower() for row in db.execute(f"SELECT name FROM {table}")}, new_names)
            self.assertEqual({row[0].lower() for row in db.execute("SELECT friend FROM character_friends")}, new_names)
            self.assertEqual(db.execute("SELECT * FROM natural_bot_pals").fetchone(),
                             (*sorted([rows[0][0].lower(),rows[1][0].lower()]),90))
            manager.hunt_bots_varied_names(db, None)
            self.assertEqual(db.execute("SELECT name,level FROM natural_bots ORDER BY level").fetchall(), rows)

    def test_natural_builds_migration_rerolls_the_spec_by_the_odds_and_is_repeatable(self):
        with manager.connect(self.save) as db:
            db.execute("CREATE TABLE natural_bots (name TEXT PRIMARY KEY, job INTEGER, spec TEXT, seed INTEGER)")
            for seed in range(100):
                db.execute("INSERT INTO natural_bots VALUES (?, 2, 'archer', ?)", (f"r{seed}", seed - 50))
                db.execute("INSERT INTO natural_bots VALUES (?, 3, 'ice', ?)", (f"m{seed}", seed * 7919 - 3))
            db.execute("INSERT INTO natural_bots VALUES ('w', 1, '', 5)")
            for _ in range(2):
                manager.hunt_bots_natural_builds(db, None)
            rogue = dict(db.execute("SELECT spec, count(*) FROM natural_bots WHERE job=2 GROUP BY spec").fetchall())
            self.assertEqual(rogue, {"assassin": 70, "archer": 30})
            mage = dict(db.execute("SELECT spec, count(*) FROM natural_bots WHERE job=3 GROUP BY spec").fetchall())
            self.assertGreater(mage["fire"], 60)
            self.assertEqual(db.execute("SELECT spec FROM natural_bots WHERE job=1").fetchone()[0], "")

    def test_update_applies_the_hunt_bot_migration_once(self):
        with patch.object(manager, "MIGRATIONS", ((manager.REVISION, manager.delos),) + tuple(
                m for m in self.shipped if "055" <= m[0] < "066" and not m[0].startswith("061"))):
            manager.prepare(self.save, self.template, Path("server"))
            manager.prepare(self.save, self.template, Path("server"))
        with manager.connect(self.save, True) as db:
            count = db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='HUNT_BOT'").fetchone()[0]
        self.assertEqual(count, len(manager.hunt_bot_rows()))

    def test_hunt_bot_data_has_the_owner_head_counts(self):
        rules = [json.loads(data) for _, data in manager.hunt_bot_rows()]
        areas = [r for r in rules if r["kind"] == "area" and not r.get("natural")]
        totals = {}
        for area in areas:
            karus, elmorad = area["hunters"]
            totals[area["zone"]] = totals.get(area["zone"], (0, 0))
            totals[area["zone"]] = (totals[area["zone"]][0] + karus, totals[area["zone"]][1] + elmorad)
        self.assertEqual(totals, {21: (20, 20), 1: (97, 0), 2: (0, 105)})

    def test_committed_template_has_the_hunt_bot_rows(self):
        data = manager.template_data(Path(__file__).resolve().parents[1] / "data" / "world-template.json")
        rows = {r[1]: r[2] for r in data["tables"]["world_reference_rules"]["rows"] if r[0] == "HUNT_BOT"}
        self.assertEqual({k: json.loads(v) for k, v in rows.items()}, {k: json.loads(v) for k, v in manager.hunt_bot_rows()})

    def test_looks_migration_replaces_only_unedited_shipped_rows_and_is_repeatable(self):
        legacy = json.loads(manager.HUNT_BOTS_051.read_text(encoding="utf-8"))["rules"]
        old_settings = legacy[0]
        with manager.connect(self.save) as db:
            ids = {1: old_settings, 1001: {"kind": "area", "edited": True}}
            for rule_id, rule in ids.items():
                db.execute("INSERT INTO world_reference_rules VALUES('HUNT_BOT',?,?)", (rule_id, json.dumps(rule, sort_keys=True)))
            for _ in range(2):
                manager.hunt_bots_looks(db, None)
            get = lambda i: json.loads(db.execute("SELECT data FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id=?", (i,)).fetchone()[0])
            shipped = {i: json.loads(d) for i, d in manager.hunt_bot_rows()}
            self.assertEqual(get(1), shipped[1])
            self.assertEqual(get(1001), {"kind": "area", "edited": True})
            count = db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='HUNT_BOT'").fetchone()[0]
            self.assertEqual(count, len(shipped) + 1)

    def test_lives_migration_creates_the_roster_table_and_keeps_edited_rows(self):
        legacy = json.loads(manager.HUNT_BOTS_053.read_text(encoding="utf-8"))["rules"]
        shipped = {i: json.loads(d) for i, d in manager.hunt_bot_rows()}
        with manager.connect(self.save) as db:
            db.execute("DELETE FROM world_reference_rules WHERE table_name='HUNT_BOT'")
            db.execute("DROP TABLE IF EXISTS hunt_bots")
            db.execute("INSERT INTO world_reference_rules VALUES('HUNT_BOT',1,?)", (json.dumps(legacy[0], sort_keys=True),))
            edited = dict(legacy[1], edited=True)
            db.execute("INSERT INTO world_reference_rules VALUES('HUNT_BOT',1000,?)", (json.dumps(edited, sort_keys=True),))
            for _ in range(2):
                manager.hunt_bots_tier3(db, None)
            get = lambda i: json.loads(db.execute("SELECT data FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id=?", (i,)).fetchone()[0])
            self.assertEqual(get(1), shipped[1])
            self.assertTrue(get(1)["party_percent"])
            self.assertEqual(get(1000), edited)
            self.assertEqual(db.execute("SELECT count(*) FROM hunt_bots").fetchone()[0], 0)
            heals = [r for r in shipped.values() if r.get("heal")]
            self.assertTrue(heals and all(r["job"] == 4 for r in heals))

    def test_natural_migration_creates_runtime_tables_adds_areas_and_is_repeatable(self):
        shipped = {i: json.loads(d) for i, d in manager.hunt_bot_rows()}
        with manager.connect(self.save) as db:
            db.execute("DELETE FROM world_reference_rules WHERE table_name='HUNT_BOT'")
            for table in ("natural_bots", "natural_bot_items"):
                db.execute(f"DROP TABLE IF EXISTS {table}")
            # An older save: one edited area row stays, the rest is inserted.
            edited = {"kind": "area", "edited": True}
            db.execute("INSERT INTO world_reference_rules VALUES('HUNT_BOT',1034,?)", (json.dumps(edited),))
            for _ in range(2):
                manager.hunt_bots_natural(db, None)
            get = lambda i: json.loads(db.execute("SELECT data FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id=?", (i,)).fetchone()[0])
            self.assertEqual(get(1034), edited)
            self.assertEqual(get(1271), shipped[1271])
            self.assertEqual(db.execute("SELECT count(*) FROM natural_bots").fetchone()[0], 0)
            self.assertEqual(db.execute("SELECT count(*) FROM natural_bot_items").fetchone()[0], 0)
        natural = [r for r in shipped.values() if r.get("natural")]
        self.assertTrue(natural and all(r["hunters"] == [0, 0] for r in natural))
        self.assertEqual({r["zone"] for r in natural}, {21, 11, 12, 1, 2})
        routes = {(r["zone"], r["nation"]) for r in shipped.values() if r["kind"] == "route"}
        self.assertTrue({(11, 1), (12, 2)} <= routes)
        for name in ("natural_bots", "natural_bot_items"):
            self.assertNotIn(name, manager.TABLES)

    def test_the_hunter_roster_is_a_runtime_table_outside_the_template(self):
        self.assertNotIn("hunt_bots", manager.TABLES)
        data = manager.template_data(Path(__file__).resolve().parents[1] / "data" / "world-template.json")
        self.assertNotIn("hunt_bots", data["tables"])

    def test_merchant_spot_migration_moves_only_unedited_spots(self):
        index, old_x, old_z, new_x, new_z = manager.MERCHANT_SPOT_MOVES[0]
        other = manager.MERCHANT_SPOT_MOVES[1]
        with manager.connect(self.save) as db:
            for i, x, z in ((index, old_x, old_z), (other[0], 1, 2)):
                spot = {"kind": "spot", "zone": 21, "nation": 1, "x": x, "z": z, "y": 0}
                db.execute("INSERT INTO world_reference_rules VALUES('MERCHANT_BOT',?,?)", (1000 + i, json.dumps(spot)))
            for _ in range(2):
                manager.merchant_bot_spots(db, None)
            read = lambda i: json.loads(db.execute("SELECT data FROM world_reference_rules WHERE table_name='MERCHANT_BOT' AND rule_id=?", (1000 + i,)).fetchone()[0])
            self.assertEqual((read(index)["x"], read(index)["z"]), (new_x, new_z))
            self.assertEqual((read(other[0])["x"], read(other[0])["z"]), (1, 2))


if __name__ == "__main__":
    unittest.main()
