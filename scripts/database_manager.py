"""Offline save preparation. The tracked world template (data/world-template.json) holds only
world rules, never accounts or characters; a missing save is created from it."""
import argparse
import csv
from contextlib import closing, contextmanager
from datetime import datetime
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
CLAN_MARKS_SQL = ROOT / "crates/reko-server/src/clan_marks.sql"
SCHEMA = 1
REVISION = "001-delos-travel"
TABLES = (
    "world_merchants", "world_spawns", "world_spawn_conditions", "world_town_starts",
    "world_monster_ai", "world_monster_loot", "world_drop_rules", "world_drop_groups",
    "world_reference_rules", "world_upgrade_item_types", "world_boss_pools", "world_boss_members",
)
INPUTS = ("reference-coefficients.csv", "reference-rules/MAGIC_TYPE5.csv")
DELOS_IDS = {3014, 3024, 3034, 3044, 3055}


@contextmanager
def connect(path, readonly=False):
    with closing(sqlite3.connect(path.resolve().as_uri() + ("?mode=ro" if readonly else "?mode=rw"), uri=True)) as db:
        with db:
            yield db


def columns(db, name):
    return [r[1] for r in db.execute(f'PRAGMA table_info("{name}")')]


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def verify(db):
    if db.execute("PRAGMA integrity_check").fetchone()[0] != "ok":
        raise ValueError("Database integrity check failed.")
    if db.execute("PRAGMA foreign_key_check").fetchone():
        raise ValueError("Database has invalid foreign keys; repair explicitly before updating.")


def readiness(db):
    issues = []
    required = {"LEVEL_UP": 80, "K_OBJECTPOS": 1, "HISTORICAL_WARP": 1,
                "QUEST_HELPER": 1, "ITEM_UPGRADE": 1, "MONSTER_TEMPLATE": 1}
    for category, minimum in required.items():
        count = db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name=?", (category,)).fetchone()[0]
        if count < minimum:
            issues.append(f"{category}: need at least {minimum} rules; found {count}")
    for name in ("world_spawns", "world_monster_ai", "world_monster_loot", "world_town_starts"):
        if not db.execute(f'SELECT EXISTS(SELECT 1 FROM "{name}")').fetchone()[0]:
            issues.append(f"{name}: missing world data")
    routes = {r[0] % 100000 for r in db.execute("SELECT rule_id FROM world_reference_rules WHERE table_name='HISTORICAL_WARP' AND rule_id/100000=30")}
    if not DELOS_IDS <= routes:
        issues.append("Delos routes are incomplete.")
    return issues


def delos(db, template=None):
    present = {int(i) % 100000: json.loads(data) for i, data in db.execute(
        "SELECT rule_id,data FROM world_reference_rules WHERE table_name='HISTORICAL_WARP' AND rule_id/100000=30")}
    if DELOS_IDS <= present.keys():
        rows = [present[i] for i in sorted(DELOS_IDS)]
    elif template and template.is_file():
        data = template_data(template)
        table = data["tables"]["world_reference_rules"]
        if table["columns"] != ["table_name", "rule_id", "data"]:
            raise ValueError("Unexpected world-rule template columns.")
        rows = [json.loads(row) for category, key, row in table["rows"]
                if category == "HISTORICAL_WARP" and key // 100000 == 30 and key % 100000 in DELOS_IDS]
        if {r["id"] for r in rows} != DELOS_IDS:
            raise ValueError("Local template is missing the five Delos routes; refresh the world template.")
    else:
        raise ValueError("Delos migration needs the current world template (data/world-template.json).")
    for row in rows:
        old = present.get(row["id"])
        # Provenance path separators do not affect gameplay. Preserve customized routes.
        if old and {k: v for k, v in old.items() if k != "source"} != {k: v for k, v in row.items() if k != "source"}:
            raise ValueError(f"Delos route {row['id']} differs from reference; review the local customization.")
        gate = db.execute("SELECT data FROM world_reference_rules WHERE table_name='K_OBJECTPOS' AND rule_id/100000=30 AND CAST(json_extract(data,'$.Type') AS INTEGER)=5 AND CAST(json_extract(data,'$.ControlNpcID') AS INTEGER)=?", (row["id"] // 10,)).fetchone()
        if not gate or int(json.loads(gate[0])["Belong"]) != row["nation"]:
            raise ValueError(f"Delos gate group {row['id']//10} is absent or has a different nation.")
        if not db.execute("SELECT 1 FROM world_town_starts WHERE zone=?", (row["zone"],)).fetchone():
            raise ValueError(f"Delos destination zone {row['zone']} needs its original town data.")
        db.execute("INSERT OR IGNORE INTO world_reference_rules VALUES('HISTORICAL_WARP',?,?)",
                   (3000000 + row["id"], json.dumps(row, sort_keys=True)))


def from_template(db, template, selectors, minimum=1):
    if not template or not template.is_file():
        raise ValueError('Pending content migration needs its original inputs or an updated world template; see docs/setup.md.')
    data = template_data(template)
    total = 0
    for name, select in selectors.items():
        table = data['tables'][name]
        names = columns(db, name)
        if table['columns'] != names:
            raise ValueError(f'Template schema mismatch: {name}.')
        keys = [r[1] for r in db.execute(f'PRAGMA table_info("{name}")') if r[5]]
        where = ' AND '.join(f'"{key}"=?' for key in keys)
        for row in table['rows']:
            record = dict(zip(names, row))
            if not select(record):
                continue
            total += 1
            values = [record[key] for key in keys]
            old = db.execute(f'SELECT * FROM "{name}" WHERE {where}', values).fetchone()
            if old is not None and tuple(row) != old:
                allowed = False
                if name == 'world_reference_rules':
                    before, after = json.loads(old[names.index('data')]), json.loads(record['data'])
                    if before == after:
                        continue
                    if record['table_name'] == 'HISTORICAL_WARP':
                        before.pop('source', None); after.pop('source', None)
                        if before == after:
                            continue
                        if before.get('zone') == 201 and after.get('zone') == 71:
                            before['zone'] = 71
                            before.pop('compatibility', None); after.pop('compatibility', None)
                            allowed = before == after
                elif name == 'world_drop_rules':
                    allowed = old[names.index('item')] == 0
                if not allowed:
                    raise ValueError(f'Local customization conflicts with template migration: {name}/{values}.')
                db.execute(f'DELETE FROM "{name}" WHERE {where}', values)
            db.execute(f'INSERT OR IGNORE INTO "{name}" VALUES ({",".join("?" for _ in row)})', row)
    if total < minimum:
        raise ValueError('World template predates this migration; obtain a current template.')


def mage_travel(db, template):
    from_template(db, template, {
        'world_reference_rules': lambda r: r['table_name'] in ('MAGIC_TYPE8', 'MAP_BOUNDS') or
            r['table_name'] == 'HISTORICAL_WARP' and
            (r['rule_id']//100000 in (30,71,72) or json.loads(r['data']).get('zone') in (71,72)),
        'world_town_starts': lambda r: r['zone'] == 72,
    }, minimum=15)
    if db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='MAGIC_TYPE8'").fetchone()[0] < 14:
        raise ValueError('Mage travel rules are incomplete.')
    if any(json.loads(r[0]).get('zone') == 201 for r in db.execute("SELECT data FROM world_reference_rules WHERE table_name='HISTORICAL_WARP'")):
        raise ValueError('Legacy Colony Zone201 routes still need migration to71.')


def combat_zones(db, template):
    data = template_data(template)
    spawns = data['tables']['world_spawns']
    ids = {dict(zip(spawns['columns'], row))['id'] for row in spawns['rows'] if dict(zip(spawns['columns'], row))['zone'] == 72}
    from_template(db, template, {
        'world_spawns': lambda r: r['zone'] == 72,
        'world_spawn_conditions': lambda r: r['entity_id'] in ids,
        'world_boss_pools': lambda r: r['zone'] == 71,
        'world_boss_members': lambda r: r['pool_id'].startswith('71:'),
        'world_reference_rules': lambda r: r['table_name'] == 'BIFROST_ACCESS',
    }, minimum=442)
    if db.execute('SELECT count(*) FROM world_spawns WHERE zone=72').fetchone()[0] != 442:
        raise ValueError('Ardream population must contain442 source-adapted entities.')


def transformations(db, template):
    from_template(db, template, {'world_reference_rules': lambda r: r['table_name'] == 'MAGIC_TYPE6'}, minimum=46)


def suppression_loot(db, template):
    from_template(db, template, {
        'world_drop_rules': lambda r: r['drop_id'] in (7005,7006,7007,7009,7040,7010,7011,7012,7014) and r['slot'] in (0,1,2) or
            r['drop_id'] in (7008,7013) and r['slot'] == 2,
        'world_drop_groups': lambda r: r['group_id'] in (82001,82002,83001,83002),
    }, minimum=29)


def zone_names(db, template):
    reference = ROOT / 'logs/reference1453/ZONE_INFO.json'
    if reference.is_file():
        rows = json.loads(reference.read_text(encoding='utf-8-sig'))
        for row in rows:
            key = int(row['ZoneNo'])
            old = db.execute("SELECT data FROM world_reference_rules WHERE table_name='ZONE_INFO' AND rule_id=?", (key,)).fetchone()
            if old and json.loads(old[0]) != row:
                raise ValueError(f'Zone metadata customization conflicts: {key}.')
            db.execute("INSERT OR IGNORE INTO world_reference_rules VALUES('ZONE_INFO',?,?)", (key,json.dumps(row,sort_keys=True)))
    else:
        from_template(db, template, {'world_reference_rules': lambda r: r['table_name'] == 'ZONE_INFO'})


def potion_balance(db, template):
    from item_balance import definitions
    for item in definitions():
        value = json.dumps(dict(price=item['price'], weight=item['weight']), sort_keys=True)
        existing = db.execute("SELECT data FROM world_reference_rules WHERE table_name='ITEM_ECONOMY' AND rule_id=?", (item['id'],)).fetchone()
        if existing and json.loads(existing[0]) != json.loads(value):
            raise ValueError(f"Item {item['id']} has a different local economy rule; refusing overwrite.")
        db.execute("INSERT OR IGNORE INTO world_reference_rules VALUES('ITEM_ECONOMY',?,?)", (item['id'], value))



def skill_type1_damage(db, template):
    """Primary1453 MAGIC_TYPE1 rows supply flat AddDamage; the client table omits that column."""
    reference = ROOT / 'logs/reference1453/MAGIC_TYPE1.json'
    if reference.is_file():
        for row in json.loads(reference.read_text(encoding='utf-8-sig')):
            key = int(row['iNum'])
            old = db.execute("SELECT data FROM world_reference_rules WHERE table_name='MAGIC_TYPE1' AND rule_id=?", (key,)).fetchone()
            if old and json.loads(old[0]) != row:
                raise ValueError(f'Skill Type1 customization conflicts: {key}.')
            db.execute("INSERT OR IGNORE INTO world_reference_rules VALUES('MAGIC_TYPE1',?,?)", (key, json.dumps(row, sort_keys=True)))
    else:
        from_template(db, template, {'world_reference_rules': lambda r: r['table_name'] == 'MAGIC_TYPE1'}, minimum=200)
    if db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='MAGIC_TYPE1'").fetchone()[0] < 200:
        raise ValueError('Skill Type1 rules are incomplete.')


def monster_magic(db, template):
    """Primary1453 K_MONSTER byMagicAttack selects when monsters cast iMagic1."""
    reference = ROOT / 'logs/reference1453/MONSTER_MAGIC.json'
    if reference.is_file():
        for row in json.loads(reference.read_text(encoding='utf-8-sig')):
            key = int(row['sSid'])
            value = dict(byMagicAttack=int(row['byMagicAttack']))
            old = db.execute("SELECT data FROM world_reference_rules WHERE table_name='MONSTER_MAGIC' AND rule_id=?", (key,)).fetchone()
            if old and json.loads(old[0]) != value:
                raise ValueError(f'Monster magic customization conflicts: {key}.')
            db.execute("INSERT OR IGNORE INTO world_reference_rules VALUES('MONSTER_MAGIC',?,?)", (key, json.dumps(value, sort_keys=True)))
    else:
        from_template(db, template, {'world_reference_rules': lambda r: r['table_name'] == 'MONSTER_MAGIC'}, minimum=700)
    if db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='MONSTER_MAGIC'").fetchone()[0] < 700:
        raise ValueError('Monster magic rules are incomplete.')


def accessory_compound(db, template):
    """Accessory compound chains; the 1453 data has none, so supplementary 2086 rows
    supply item chains, costs and scroll. Success rates are an owner rule in code."""
    reference = ROOT / 'logs/reference2086/ACCESSORY_UPGRADE.json'
    if reference.is_file():
        for row in json.loads(reference.read_text(encoding='utf-8-sig')):
            key = int(row['nIndex'])
            value = {name: row[name] for name in ('strNote', 'nOriginType', 'nOriginItem', 'nReqItem1', 'nReqNoah', 'nGiveItem', 'nNPCNum')}
            old = db.execute("SELECT data FROM world_reference_rules WHERE table_name='ACCESSORY_UPGRADE' AND rule_id=?", (key,)).fetchone()
            if old and json.loads(old[0]) != value:
                raise ValueError(f'Accessory recipe customization conflicts: {key}.')
            db.execute("INSERT OR IGNORE INTO world_reference_rules VALUES('ACCESSORY_UPGRADE',?,?)", (key, json.dumps(value, sort_keys=True)))
    elif template and template.is_file() and any(
            row[0] == 'ACCESSORY_UPGRADE' for row in template_data(template)['tables']['world_reference_rules']['rows']):
        from_template(db, template, {'world_reference_rules': lambda r: r['table_name'] == 'ACCESSORY_UPGRADE'}, minimum=300)
    else:
        # Optional supplementary data: without it the anvil refuses accessory compounds,
        # but later 1453 migrations must still apply.
        print('Accessory compound recipes unavailable; accessory compounding stays disabled.')
        return
    if db.execute("SELECT count(*) FROM world_reference_rules WHERE table_name='ACCESSORY_UPGRADE'").fetchone()[0] < 300:
        raise ValueError('Accessory compound recipes are incomplete.')


def accessory_recipes(db, template):
    """Saves that recorded 010 before the tracked template existed may hold no recipes: fill
    them from the template, but leave any save that already has recipes (even edited) alone."""
    if db.execute("SELECT 1 FROM world_reference_rules WHERE table_name='ACCESSORY_UPGRADE'").fetchone():
        return
    from_template(db, template, {'world_reference_rules': lambda r: r['table_name'] == 'ACCESSORY_UPGRADE'}, minimum=300)


# Owner schedule (server local time). Rows are owner-editable data; local edits are kept.
EVENT_SCHEDULE = {
    1: dict(event='temple', days='daily', time='22:15', level_min=60, level_max=80, chest=379156000,
            waves=3, fee=100000, capacity=33, enabled=True),
    2: dict(event='temple', days='daily', time='23:30', level_min=45, level_max=59, chest=379155000,
            waves=2, fee=100000, capacity=33, enabled=True),
    3: dict(event='lunar', days=['fri'], time='20:00', minutes=120, zones=[61, 62, 64], level_min=35,
            level_max=83, nation_cap=150, np_kill=64, np_death=50, invasion=True,
            victory_noah=100000, victory_exp=5000, enabled=True),
    4: dict(event='darklunar', days=['thu'], time='20:00', minutes=120, zones=[63], level_min=35,
            level_max=59, nation_cap=150, np_kill=64, np_death=50, invasion=False,
            victory_noah=100000, victory_exp=5000, enabled=True),
    5: dict(event='siege', days=['sun'], time='20:00', countdown_minutes=10, minutes=60, enabled=True),
}
SUMMON_FIELDS = ('sIndex', 'bLevel', 'bStage', 'bStageLevel', 'sTime', 'sSid', 'sCount', 'sPosX', 'sPosZ', 'bRange')


def world_events(db, template):
    """Forgotten Temple waves from 1453 MONSTER_CHALLENGE_SUMMON_LIST plus the owner event schedule."""
    reference = ROOT / 'logs/reference1453/MONSTER_CHALLENGE_SUMMON_LIST.json'
    if reference.is_file():
        for row in json.loads(reference.read_text(encoding='utf-8-sig')):
            key = int(row['sIndex'])
            value = {name: int(row[name]) for name in SUMMON_FIELDS}
            old = db.execute("SELECT data FROM world_reference_rules WHERE table_name='MONSTER_CHALLENGE_SUMMON_LIST' AND rule_id=?", (key,)).fetchone()
            if old and json.loads(old[0]) != value:
                raise ValueError(f'Forgotten Temple wave customization conflicts: {key}.')
            db.execute("INSERT OR IGNORE INTO world_reference_rules VALUES('MONSTER_CHALLENGE_SUMMON_LIST',?,?)", (key, json.dumps(value, sort_keys=True)))
    else:
        from_template(db, template, {'world_reference_rules': lambda r: r['table_name'] == 'MONSTER_CHALLENGE_SUMMON_LIST'}, minimum=224)
    for level, minimum in ((2, 56), (3, 56)):
        stages = db.execute("SELECT count(DISTINCT json_extract(data,'$.bStage')) FROM world_reference_rules WHERE table_name='MONSTER_CHALLENGE_SUMMON_LIST' AND json_extract(data,'$.bLevel')=?", (level,)).fetchone()[0]
        if stages < minimum:
            raise ValueError(f'Forgotten Temple waves for bracket {level} are incomplete.')
    for key, value in EVENT_SCHEDULE.items():
        db.execute("INSERT OR IGNORE INTO world_reference_rules VALUES('EVENT_SCHEDULE',?,?)", (key, json.dumps(value, sort_keys=True)))


# Quest flags whose turn-in now returns to the re-offer state (4), mirrored from
# npc_scripts.rs REPEATABLE_QUESTS.
REPEATABLE_QUESTS = (114, 115, 116, 117, 118, 214, 215, 216, 217, 218, 307, 308, 309, 310, 311,
                     312, 313, 314, 315, 316, 317, 318)


def quest_corrections(db, template):
    """Quest 883 names LICH 4501 and nonexistent prototype 1551; its Karus twin
    882 uses the spawned LICH 4551, so 1551 is read as 4551. Repeatable ingredient
    quests completed under the earlier one-shot rule return to state 4."""
    row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='QUEST_MONSTER' AND rule_id=883").fetchone()
    if row:
        data = json.loads(row[0])
        if str(data.get('sNum1b')) == '1551':
            data['sNum1b'] = '4551'
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='QUEST_MONSTER' AND rule_id=883", (json.dumps(data),))
        elif str(data.get('sNum1b')) != '4551':
            raise ValueError('Quest 883 target customization conflicts.')
    if db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='character_quests'").fetchone():
        marks = ','.join('?' * len(REPEATABLE_QUESTS))
        db.execute(f"UPDATE character_quests SET state=4 WHERE state=2 AND quest IN ({marks})", REPEATABLE_QUESTS)

def siege_schedule(db, template):
    """Owner decision: the siege battle runs 20:00-21:00, so its 10-minute countdown
    starts at 19:50. Only the row shipped by 011-world-events is moved."""
    shipped = json.dumps(EVENT_SCHEDULE[5], sort_keys=True)
    moved = json.dumps(dict(EVENT_SCHEDULE[5], time='19:50'), sort_keys=True)
    db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='EVENT_SCHEDULE' AND rule_id=5 AND data=?",
               (moved, shipped))


# Owner-approved quest content (round 2). Supplementary 2086 K_NPCPOS places LICH
# 4501 (the El Morad Symbol dropper for Karus quest 69) in zone 2; NumNPC 4, range 5.
LICH_SOURCE = 'owner-approved/2086-K_NPCPOS-lich-4501'
LICH_GROUPS = ((1354, 1872), (1332, 1777), (1338, 1820))
# (drop table, slot, required empty item, item, chance). 851 is the spawned twin of
# Wild Bandicoot 801, whose 1453 slot 2 drops Teeth of Bandicoot at 5000; 851 keeps the
# same slot and chance with the item stripped. Rabuma 7003 gives the MSS I proof.
QUEST_DROPS = ((851, 2, 379078000, 5000), (7003, 2, 910117000, 10000))


def quest_content(db, template):
    """LICH 4501 in zone 2, Wild Bandicoot teeth and the Rabuma proof (quests 69,
    102 and 600). Idempotent; refuses to overwrite customized drop slots."""
    row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='MONSTER_TEMPLATE' AND rule_id=4501").fetchone()
    if not row or not db.execute("SELECT 1 FROM world_monster_loot WHERE prototype=4501").fetchone():
        raise ValueError('LICH 4501 template or loot is missing; import the 1453 monster catalog first.')
    if not db.execute("SELECT 1 FROM world_town_starts WHERE zone=81").fetchone():
        raise ValueError('Zone 81 start position is missing.')
    if not db.execute("SELECT 1 FROM world_spawns WHERE source=?", (LICH_SOURCE,)).fetchone():
        t = json.loads(row[0])
        next_id = db.execute("SELECT MAX(id) FROM world_spawns").fetchone()[0] + 1
        for group, (x, z) in enumerate(LICH_GROUPS):
            for ordinal in range(4):
                if next_id > 29999:
                    raise ValueError('No free world spawn IDs for LICH 4501.')
                db.execute("INSERT INTO world_spawns VALUES (?,?,?,?,1,2,4501,?,?,0,0,0,?,?,?,?,0,?,?,?,?,?,?,?,?,?,?,?,?,30000,0,1,'')",
                           (next_id, LICH_SOURCE, group, ordinal, t['appearance'], t['name'], t['level'], t['size'],
                            *t['weapons'], (x - 5) * 10, (z + 5) * 10, (x + 5) * 10, (z - 5) * 10, t['hp'], t['armor'],
                            *t['resistance']))
                db.execute("INSERT INTO world_spawn_conditions VALUES (?,1,'',0,0,0)", (next_id,))
                next_id += 1
    for drop, slot, item, chance in QUEST_DROPS:
        old = db.execute("SELECT item,chance FROM world_drop_rules WHERE drop_id=? AND slot=?", (drop, slot)).fetchone()
        if old == (item, chance):
            continue
        if old is not None and old[0] != 0:
            raise ValueError(f'Drop slot {drop}/{slot} customization conflicts.')
        db.execute("INSERT INTO world_drop_rules VALUES (?,?,?,?) ON CONFLICT(drop_id,slot) DO UPDATE SET item=excluded.item,chance=excluded.chance",
                   (drop, slot, item, chance))

# Border Defence War (owner rules). Row 1 holds timings, room size, the local reward
# proposal (NP) and the local monument placement; brackets hold monument stats for
# the owner to tune. 015 shipped no schedule row; 016 adds the owner schedule and rewards.
BDW_RULE = dict(signup_minutes=5, prepare_seconds=30, fight_minutes=20, result_seconds=20, room_size=8,
                win_np=200, participation_np=50, karus_monument=[60, 75], elmorad_monument=[205, 200],
                native_ui=True)
BDW_BRACKETS = {
    1: dict(level_min=50, level_max=59, monument_hp=50000, monument_armor=300, monument_resistance=100),
    2: dict(level_min=60, level_max=69, monument_hp=80000, monument_armor=400, monument_resistance=100),
    3: dict(level_min=70, level_max=80, monument_hp=120000, monument_armor=500, monument_resistance=100),
}


def border_defence(db, template):
    """Border Defence War rules and per-bracket monument defaults; local edits are kept."""
    db.execute("INSERT OR IGNORE INTO world_reference_rules VALUES('BDW_RULE',1,?)", (json.dumps(BDW_RULE, sort_keys=True),))
    for key, value in BDW_BRACKETS.items():
        db.execute("INSERT OR IGNORE INTO world_reference_rules VALUES('BDW_BRACKET',?,?)", (key, json.dumps(value, sort_keys=True)))


# Owner decisions: winners still in the room get one Red Treasure Chest (379154000)
# and the bracket NP; losers and draws who stayed get 75 NP; leavers nothing.
# Sign-up runs 10 minutes with a server-wide reminder 5 minutes in, daily at
# 12:00 and 19:30 (server local time) for every bracket.
BDW_RULE_016 = dict(BDW_RULE, signup_minutes=10, signup_reminder_minutes=5, win_np=0,
                    win_item=379154000, participation_np=75)
BDW_WIN_NP = {1: 250, 2: 300, 3: 400}
BDW_SCHEDULE = {6: dict(event='bdw', days='daily', time='12:00', enabled=True),
                7: dict(event='bdw', days='daily', time='19:30', enabled=True)}


def border_defence_owner(db, template):
    """BDW rewards, registration window and schedule. Only rows still equal to the
    015 defaults are updated; owner-edited rows are kept. Schedule rows are added
    once (an existing owner row with the same ID is kept)."""
    def update(table, key, shipped, value):
        db.execute("UPDATE world_reference_rules SET data=? WHERE table_name=? AND rule_id=? AND data=?",
                   (json.dumps(value, sort_keys=True), table, key, json.dumps(shipped, sort_keys=True)))
    update('BDW_RULE', 1, BDW_RULE, BDW_RULE_016)
    for key, value in BDW_BRACKETS.items():
        update('BDW_BRACKET', key, value, dict(value, win_np=BDW_WIN_NP[key]))
    for key, value in BDW_SCHEDULE.items():
        db.execute("INSERT OR IGNORE INTO world_reference_rules VALUES('EVENT_SCHEDULE',?,?)", (key, json.dumps(value, sort_keys=True)))


# Owner monument placement (map x, z). Each side is moved only while it still
# holds the 015 placement, so an owner-edited position is kept.
BDW_MONUMENTS_017 = dict(karus_monument=([60, 75], [44, 128]),
                         elmorad_monument=([205, 200], [212, 136]))


def border_defence_monuments(db, template):
    """Moves the BDW monuments to the owner placement."""
    row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='BDW_RULE' AND rule_id=1").fetchone()
    if row is None:
        return
    rule = json.loads(row[0])
    changed = False
    for key, (shipped, placed) in BDW_MONUMENTS_017.items():
        if rule.get(key) == shipped:
            rule[key] = placed
            changed = True
    if changed:
        db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='BDW_RULE' AND rule_id=1",
                   (json.dumps(rule, sort_keys=True),))


# Owner rule: monument HP x10 (an 8-player party destroyed the old monument in
# about 20 s). A bracket is raised only while its HP still holds the shipped
# value, so an owner-tuned HP is kept.
BDW_MONUMENT_HP_018 = {1: (50000, 500000), 2: (80000, 800000), 3: (120000, 1200000)}


def set_monument_hp(db, changes):
    """Sets each BDW bracket's monument HP while it still holds the expected value."""
    for key, (shipped, raised) in changes.items():
        row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='BDW_BRACKET' AND rule_id=?",
                         (key,)).fetchone()
        if row is None:
            continue
        bracket = json.loads(row[0])
        if bracket.get('monument_hp') == shipped:
            bracket['monument_hp'] = raised
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='BDW_BRACKET' AND rule_id=?",
                       (json.dumps(bracket, sort_keys=True), key))


def border_defence_monument_hp(db, template):
    """Raises the BDW monument HP of each bracket still at the shipped value."""
    set_monument_hp(db, BDW_MONUMENT_HP_018)


# Owner rule: tenfold was too much; monument HP is four times the original
# (200000 / 320000 / 480000). Owner-tuned values are kept.
BDW_MONUMENT_HP_019 = {key: (raised, shipped * 4) for key, (shipped, raised) in BDW_MONUMENT_HP_018.items()}


def border_defence_monument_hp_4x(db, template):
    """Lowers the BDW monument HP from the 018 values to four times the original."""
    set_monument_hp(db, BDW_MONUMENT_HP_019)


# Owner rule: 4x was still too much; monument HP is twice the original
# (100000 / 160000 / 240000). Owner-tuned values are kept.
BDW_MONUMENT_HP_020 = {key: (lowered, lowered // 2) for key, (_, lowered) in BDW_MONUMENT_HP_019.items()}


def border_defence_monument_hp_2x(db, template):
    """Lowers the BDW monument HP from the 019 values to twice the original."""
    set_monument_hp(db, BDW_MONUMENT_HP_020)


# The supplied 1453 K_NPCPOS stores most patrol routes mangled by a numeric
# import (scientific notation) and Open-KO ships no spawn data, so 2086 routes
# are the fallback. A route is taken only where the 1453 spawn is movement 3
# with an unreadable path and a 2086 row of the same zone and NPC has the same
# facing, a start point inside the 1453 spawn box (+2 tiles) and a digit prefix
# equal (relative 2e-4) to the surviving 1453 mantissa. Only the first
# dot-count points are kept (the count follows from the exponent).
# Key: (zone, prototype, x0, z0, x1, z1, direction) -> 8 digits per point.
PATROL_FALLBACK_021 = {
    (11, 21011, 5270, 5960, 5300, 5910, 180): '0528059305430589',
    (11, 21011, 5270, 5200, 5310, 5140, 91): '0528051705240525',
    (12, 11011, 5270, 5960, 5300, 5910, 180): '0528059305430589',
    (12, 11011, 5270, 5200, 5310, 5140, 91): '0528051705240525',
}


def patrol_routes(db, template):
    """Replaces unreadable movement-3 routes with the matched 2086 fallback."""
    for key, path in PATROL_FALLBACK_021.items():
        db.execute("UPDATE world_spawns SET path=? WHERE monster=0 AND move_type=3 AND path LIKE '%E+%' AND "
                   "zone=? AND prototype=? AND x0=? AND z0=? AND x1=? AND z1=? AND direction=?", (path, *key))


def armour_set_bonuses(db, template):
    """Adds the known 1453 armour set bonus rules (SET_ITEM) as reference rules."""
    spec = importlib.util.spec_from_file_location('set_item_data', Path(__file__).with_name('set_item_data.py'))
    data = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(data)
    for row in data.SET_ITEMS:
        db.execute("INSERT OR IGNORE INTO world_reference_rules VALUES('SET_ITEM',?,?)",
                   (row[0], json.dumps(dict(zip(data.SET_COLUMNS, row[1:])), sort_keys=True)))

def monster_evasion(db, template):
    """Known 1453 monster evasion rates (K_MONSTER sEvadeRate) for player hit/miss rolls."""
    spec = importlib.util.spec_from_file_location('monster_evade_data', Path(__file__).with_name('monster_evade_data.py'))
    data = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(data)
    for sid, evade in data.MONSTER_EVADE.items():
        db.execute("INSERT OR IGNORE INTO world_reference_rules VALUES('MONSTER_EVADE',?,?)",
                   (sid, json.dumps({'evade': evade}, sort_keys=True)))


LETTERS_SQL = Path(__file__).resolve().parents[1] / "crates" / "reko-server" / "src" / "letters.sql"


def letters(db, template):
    """Creates the mailbox table for a save made before letters existed (idempotent)."""
    for statement in LETTERS_SQL.read_text(encoding="utf-8").split(";"):
        if statement.strip():
            db.execute(statement)


NEUTRAL_SOURCES = (("\\assets\\Server\\MAP\\", "Open-KO map "), ("\\lCAFILES\\Map\\", "2086 map "))


def neutral_sources(db, template):
    """Rewrites provenance notes that named local reference folders (never read at runtime)."""
    rows = db.execute("SELECT table_name, rule_id, data FROM world_reference_rules WHERE table_name='HISTORICAL_WARP'").fetchall()
    for table, rule, data in rows:
        value = json.loads(data)
        source = value.get("source")
        for marker, label in NEUTRAL_SOURCES:
            if isinstance(source, str) and marker in source:
                value["source"] = label + source.split(marker, 1)[1]
                db.execute("UPDATE world_reference_rules SET data=? WHERE table_name=? AND rule_id=?",
                           (json.dumps(value, sort_keys=True), table, rule))
                break


def item_seal(db, template):
    """Adds the per-item flag byte (4 = sealed) to saved bags, equipment and the inn, and the
    account seal password table. Player tables are skipped when a save has none (idempotent)."""
    db.execute("CREATE TABLE IF NOT EXISTS account_seal_passwords (account TEXT PRIMARY KEY COLLATE NOCASE, password_hash TEXT NOT NULL)")
    for table in ("character_inventory", "character_equipment", "account_storage", "character_costumes"):
        columns = {r[1] for r in db.execute(f"PRAGMA table_info({table})")}
        if columns and "flag" not in columns:
            db.execute(f"ALTER TABLE {table} ADD COLUMN flag INTEGER NOT NULL DEFAULT 0")


ONLINE_SQL = Path(__file__).resolve().parents[1] / "crates" / "reko-server" / "src" / "online.sql"


def online_characters(db, template):
    """Creates the table of logged-in characters the admin tool reads (idempotent; the server clears it at start)."""
    db.execute(ONLINE_SQL.read_text(encoding="utf-8"))


CLAN_FUND_SQL = Path(__file__).resolve().parents[1] / "crates" / "reko-server" / "src" / "clan_fund.sql"


def clan_fund(db, template):
    """Creates the clan NP fund and per-member donation tables (idempotent; player data, not in the template)."""
    for statement in CLAN_FUND_SQL.read_text(encoding="utf-8").split(";"):
        if statement.strip():
            db.execute(statement)


# Owner rule: NPC armour merchants sell up to plate tier only. Item family = item id // 1_000_000;
# full plate, chitin, chitin shell (and the mage/priest equivalents) and the 5xx dragon sets are
# refused at purchase. Deleting a row re-enables that family.
SHOP_EXCLUDED_FAMILIES = {
    204: "Full Plate", 205: "Chitin", 206: "Chitin Shell",
    244: "Rogue Full Plate", 245: "Rogue Chitin", 246: "Rogue Chitin Shell",
    264: "Crystal", 265: "Crimson", 266: "Complete",
    284: "Priest Full Plate", 285: "Priest Chitin", 286: "Priest Chitin Shell",
    507: "Dragon Flight", 547: "Mythril", 567: "Ron's", 587: "Trial",
}


def armour_shop_tiers(db, template):
    """Adds the owner's NPC shop exclusions (idempotent; owner-edited rows are kept)."""
    for family, name in SHOP_EXCLUDED_FAMILIES.items():
        db.execute("INSERT OR IGNORE INTO world_reference_rules VALUES('SHOP_EXCLUDED_FAMILY',?,?)",
                   (family, json.dumps({"name": name}, sort_keys=True)))

# Owner rule: weapon merchants sell low-class items only. Keyed by the item table's selling
# group (item selling group, e.g. 201 = Arms/Weapon merchants, 101 = Mori); items whose
# grade (1 low, 2 middle, 3 high; the in-game "Item Grade" line) exceeds max_grade are
# refused at purchase. Deleting a row lifts the cap for that group.
SHOP_MAX_GRADES = {201: 1, 101: 1}


def weapon_shop_grades(db, template):
    """Adds the owner's weapon shop grade caps (idempotent; owner-edited rows are kept)."""
    for group, grade in SHOP_MAX_GRADES.items():
        db.execute("INSERT OR IGNORE INTO world_reference_rules VALUES('SHOP_MAX_GRADE',?,?)",
                   (group, json.dumps({"max_grade": grade}, sort_keys=True)))


# Owner rule: ordinary Kecoon drop tables (every Kecoon variant except the
# Kekurikekukaka boss tables 111/116/117/161) drop the Kekuri Ring at 1 in 1000
# instead of the source 200/10000 (2%). Only rows still at the source value change.
KEKURI_RING = 330310014
KECOON_DROP_TABLES = (100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 112, 113, 114, 115,
                      150, 151, 152, 153, 154, 155, 156, 157, 158, 159)


def kecoon_kekuri_ring(db, template):
    """Lowers the Kekuri Ring chance of ordinary Kecoons (owner-edited rows are kept)."""
    marks = ",".join("?" * len(KECOON_DROP_TABLES))
    db.execute(f"UPDATE world_drop_rules SET chance=10 WHERE item=? AND chance=200 AND drop_id IN ({marks})",
               (KEKURI_RING, *KECOON_DROP_TABLES))


# Owner rule: sundries merchants (selling group 255) stop selling monster materials,
# quest items, jewels, Iron bar and the listed scrolls; potions, prayers, class stones,
# coins, Silver bar, stat scrolls, guardians and transform scrolls stay. Keyed by item id;
# NPC shops refuse these at purchase. Deleting a row re-enables that item.
SHOP_EXCLUDED_ITEMS = {
    379007000: "Tooth of Smilodon", 379010000: "Gabolt scales", 379011000: "Bone of Dragon tooth",
    379014000: "Blood of Glyptodont", 379015000: "Bezoar of Glyptodont", 379040000: "Tail of Shaula",
    379041000: "Tail of Lesath", 379042000: "Fang of Bakirra", 379043000: "Gavolt wing",
    379044000: "Zombie Eye", 379045000: "Cursed Bone", 379046000: "Feather of Harpy Queen",
    379047000: "Holy water of Temple", 379063000: "Scream Scroll", 379064000: "Magic Shield Scroll",
    379065000: "Absolute Power Scroll", 379066000: "Judgment Scroll",
    379069000: "Spell of thorn", 379070000: "Spell of impact", 379076000: "Iron bar",
    379077000: "Silan Bone", 379078000: "Teeth of Bandicoot",
    379098000: "Sweeping Potion", 379099000: "Magic Hammer",
    379100000: "Wolf's Heart", 379105000: "Abyss Fire", 379112000: "Abyss Eye",
    379113000: "Abyss Wing", 379114000: "Abyss Lullaby", 379201000: "Tentacle",
    379202000: "Poison Sack", 379203000: "Bee Sting", 379204000: "Tyon Meat",
    379236000: "Magic Jewel Powder", 379237000: "Goblin Armor Formalwear", 379238000: "Complete Goblin Armor",
    379239000: "Proof of Spirit", 379240000: "Proof of Body", 379241000: "Holy Water of Poison",
    379242000: "Armband of Magic Power", 379243000: "Stamp of Strength", 379244000: "Nostrum of Constitution",
    379245000: "Nostrum of Speed", 379246000: "Stamp of Dexterity", 379247000: "Nostrum of Magic",
    379248000: "Stamp of Magic Power", 379249000: "Nostrum of Wisdom", 379250000: "Stamp of Intelligence",
    379251000: "Kekoon gallbladder", 379252000: "Black silk spool", 379253000: "Skeleton",
    379254000: "Wolf Hide", 379270000: "Smirdon Meat", 379271000: "Smirdon Hide",
    379272000: "Silver Feather", 379274000: "Rotten Eye", 379275000: "Coarse Ground Bone",
    379276000: "Oath of Darkness", 379277000: "Ork Talisman", 389065000: "Low quality jewel",
    389074000: "Crude Sapphire", 389075000: "Crystal", 389076000: "Opal",
    392012000: "Undying Bone", 700001000: "Redistribution Item", 910017000: "Bulture Horn",
    910021000: "Ork Talisman", 910165000: "Wolfman's Toe Nail",
}


def sundries_shop_items(db, template):
    """Adds the owner's sundries shop exclusions (idempotent; owner-edited rows are kept)."""
    for item, name in SHOP_EXCLUDED_ITEMS.items():
        db.execute("INSERT OR IGNORE INTO world_reference_rules VALUES('SHOP_EXCLUDED_ITEM',?,?)",
                   (item, json.dumps({"name": name}, sort_keys=True)))


# Owner rule: Dusk Orc (level 40, closest to the level 41 Moradon quest 569,
# exchange 547) drops the Ork Talisman that quest asks for at 25%. Its source
# table holds the same-named 910021000, which no quest or exchange uses.
ORC_TALISMAN_DROP_TABLES = (1672,)


def orc_talisman_drop(db, template):
    """Swaps the unused Ork Talisman drop for the quest one (rows whose item was changed are kept)."""
    marks = ",".join("?" * len(ORC_TALISMAN_DROP_TABLES))
    db.execute(f"UPDATE world_drop_rules SET item=379277000, chance=2500 WHERE item=910021000 AND slot>=2 AND drop_id IN ({marks})",
               ORC_TALISMAN_DROP_TABLES)


def clan_marks(db, template):
    """Creates persistent clan emblems without changing existing clan/player rows."""
    for statement in CLAN_MARKS_SQL.read_text(encoding='utf-8').split(';'):
        if statement.strip():
            db.execute(statement)


MONSTER_LOOT = ROOT / "data/monster-loot.json"


def monster_loot(db, template):
    """Applies the shipped monster loot (Open-KO 1298 data, see docs/re/world-services.md).
    Missing groups are added. A drop table is replaced only while it still equals its shipped
    previous state (rows with item 0 or chance 0 ignored); owner-edited tables are kept."""
    data = json.loads(MONSTER_LOOT.read_text(encoding="utf-8"))
    for group, items in data["groups"].items():
        if not db.execute("SELECT 1 FROM world_drop_groups WHERE group_id=?", (int(group),)).fetchone():
            db.executemany("INSERT INTO world_drop_groups VALUES(?,?,?)",
                           [(int(group), slot, item) for slot, item in enumerate(items)])
    live = lambda rows: sorted(tuple(r) for r in rows if r[1] != 0 and r[2] != 0)
    for table in data["tables"]:
        current = db.execute("SELECT slot,item,chance FROM world_drop_rules WHERE drop_id=?", (table["id"],)).fetchall()
        if live(current) != live(table["before"]):
            continue
        db.execute("DELETE FROM world_drop_rules WHERE drop_id=?", (table["id"],))
        db.executemany("INSERT INTO world_drop_rules VALUES(?,?,?,?)",
                       [(table["id"], slot, item, chance) for slot, item, chance in table["after"]])


# Passive enemy service NPCs of the war zones (inn hosts, sundries, zone 64 services); owner
# requirement: all of them respawn after 4.4 hours (the zone 62 value), see docs/re/events.md.
WAR_SERVICE_ZONES = (61, 62, 63, 64)
WAR_SERVICE_PROTOTYPES = (12000, 12120, 22000, 22120, 13003, 13005, 13007, 16096, 16097)
WAR_SERVICE_RESPAWN_MS = 16000000


def war_service_respawn(db, template):
    """War-zone service NPCs respawn after 4.4 hours; zone 63 rows no longer stay dead."""
    zones = ",".join("?" * len(WAR_SERVICE_ZONES))
    protos = ",".join("?" * len(WAR_SERVICE_PROTOTYPES))
    db.execute(f"UPDATE world_spawns SET respawn_ms=?, regen_type=0 WHERE monster=0 AND zone IN ({zones}) "
               f"AND prototype IN ({protos})",
               (WAR_SERVICE_RESPAWN_MS, *WAR_SERVICE_ZONES, *WAR_SERVICE_PROTOTYPES))


# Owner requirement (known 1453 TempleEventFinish): every Border Defence War winner gets
# 500 NP. The per-bracket 250 / 300 / 400 NP of migration 016 would override the rule
# value, so shipped bracket values move to 500 too; edited rows are kept.
BDW_WINNER_NP = 500


def bdw_winner_np(db, template):
    """BDW winners get 500 NP (rule row only while still 0, brackets only at shipped values)."""
    def patch(table, key, old, new):
        row = db.execute("SELECT data FROM world_reference_rules WHERE table_name=? AND rule_id=?", (table, key)).fetchone()
        if row is None:
            return
        data = json.loads(row[0])
        if data.get("win_np") == old:
            data["win_np"] = new
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name=? AND rule_id=?",
                       (json.dumps(data, sort_keys=True), table, key))
    patch('BDW_RULE', 1, 0, BDW_WINNER_NP)
    for key, shipped in BDW_WIN_NP.items():
        patch('BDW_BRACKET', key, shipped, BDW_WINNER_NP)


# Owner decision: the Border Defence War reward returns to the previous owner rule
# (bracket NP 250 / 300 / 400, rule win_np 0); migration 038's 500 NP is reverted
# where it is still the shipped 038 value, edited rows are kept.
def bdw_reward_restore(db, template):
    """Reverts 038: bracket win_np 500 -> shipped 250/300/400 and rule win_np 500 -> 0."""
    def patch(table, key, old, new):
        row = db.execute("SELECT data FROM world_reference_rules WHERE table_name=? AND rule_id=?", (table, key)).fetchone()
        if row is None:
            return
        data = json.loads(row[0])
        if data.get("win_np") == old:
            data["win_np"] = new
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name=? AND rule_id=?",
                       (json.dumps(data, sort_keys=True), table, key))
    patch('BDW_RULE', 1, BDW_WINNER_NP, 0)
    for key, shipped in BDW_WIN_NP.items():
        patch('BDW_BRACKET', key, BDW_WINNER_NP, shipped)


# Owner decision: the troll family's generated-item slot (slot 0, item 8) drops at 3800
# like other grade-8 monsters (Apostle, Harpy) instead of 7200. Troll King is not listed.
TROLL_DROP_IDS = (1721, 1722, 1723, 1724, 1741, 1742, 1743, 1744, 1771, 1772, 1773, 1774, 6915, 6918)
TROLL_GENERATED_ITEM = 8
TROLL_GENERATED_OLD, TROLL_GENERATED_NEW = 7200, 3800


def troll_generated_drop(db, template):
    """Troll / Warrior / Berserker / Captain slot 0 item 8: chance 7200 -> 3800 (only rows still at 7200)."""
    marks = ",".join("?" * len(TROLL_DROP_IDS))
    db.execute(f"UPDATE world_drop_rules SET chance=? WHERE slot=0 AND item=? AND chance=? AND drop_id IN ({marks})",
               (TROLL_GENERATED_NEW, TROLL_GENERATED_ITEM, TROLL_GENERATED_OLD, *TROLL_DROP_IDS))


# Owner rule: Scolar and Cardinal drop their generated item (slot 0) at most at 3800, like the
# trolls in 040; (drop_id, grade code, shipped chance).
SCHOLAR_CARDINAL_DROPS = ((1204, 6, 10000), (1211, 5, 5100), (1250, 5, 6200), (1254, 6, 6200), (6910, 5, 5100))
SCHOLAR_CARDINAL_CHANCE = 3800


def scholar_cardinal_generated_drop(db, template):
    """Scolar / Cardinal slot 0 generated item: shipped chance -> 3800 (only rows still at it)."""
    for drop_id, item, old in SCHOLAR_CARDINAL_DROPS:
        db.execute("UPDATE world_drop_rules SET chance=? WHERE drop_id=? AND slot=0 AND item=? AND chance=?",
                   (SCHOLAR_CARDINAL_CHANCE, drop_id, item, old))


# Owner rule: Harpy and Raven Harpy drop Mirage Dagger(+1) at 500; (drop_id, shipped chance).
HARPY_DAGGER = 111110001
HARPY_DAGGER_DROPS = ((2201, 1500), (2221, 1500), (2251, 1500), (6928, 1500),
                      (2202, 1800), (2222, 1800), (2252, 1800), (6919, 1800))
HARPY_DAGGER_CHANCE = 500


def harpy_dagger_drop(db, template):
    """Harpy / Raven Harpy Mirage Dagger(+1): shipped chance -> 500 (only rows still at it)."""
    for drop_id, old in HARPY_DAGGER_DROPS:
        db.execute("UPDATE world_drop_rules SET chance=? WHERE drop_id=? AND item=? AND chance=?",
                   (HARPY_DAGGER_CHANCE, drop_id, HARPY_DAGGER, old))


# Owner rule: BDW monuments weaken late in the fight: 75% of their starting armor and
# resistances with 10 minutes left, 50% with 5 (`[minutes_left, percent]` steps; an
# empty list disables it). Added only where the rule row has no such field yet.
BDW_MONUMENT_DECAY = [[10, 75], [5, 50]]


def bdw_monument_decay(db, template):
    """Adds monument_decay to BDW_RULE row 1 when missing (owner-set values are kept)."""
    row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='BDW_RULE' AND rule_id=1").fetchone()
    if row is None:
        return
    rule = json.loads(row[0])
    if "monument_decay" not in rule:
        rule["monument_decay"] = BDW_MONUMENT_DECAY
        db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='BDW_RULE' AND rule_id=1",
                   (json.dumps(rule, sort_keys=True),))


# Owner decision: gear is never stricter than the known 1453 server, which checks each item's own
# ITEM row. The rows hold the stats (str, sta, dex, int, cha) of items where that row is lower
# than the client formula (base plus extension; only INT occurs), and the server takes the lower
# value.
ITEM_REQUIREMENTS = ROOT / "data/item-requirements.json"


def item_requirements(db, template):
    """Adds ITEM_REQUIREMENT rule rows (item id -> lower stat needs); existing rows are kept."""
    rules = json.loads(ITEM_REQUIREMENTS.read_text(encoding="utf-8"))["rules"]
    db.executemany("INSERT OR IGNORE INTO world_reference_rules VALUES('ITEM_REQUIREMENT',?,?)",
                   [(int(item), json.dumps(need, sort_keys=True)) for item, need in rules.items()])


# Owner rule: server-only merchant bots stand in towns with an open native selling stall
# (now Moradon 70, Luferson 20, El Morad 20, see migration 050). The data file holds the settings, stall positions,
# product pools, visible gear sets, name parts and merchant messages; rows are keyed by kind
# (1 settings, 1000+ positions, 2000+ pools, 3000+ looks, 4000 names, 4001 messages).
# Editing a row in the save re-tunes the bots at the next server start; deleting all rows
# turns them off. See docs/re/social.md, "Merchant bots".
MERCHANT_BOTS = ROOT / "data/merchant-bots.json"
MERCHANT_BOT_BASES = {"settings": 1, "spot": 1000, "pool": 2000, "look": 3000, "names": 4000, "adverts": 4001}


def merchant_bot_rows():
    """The shipped rule rows as (rule_id, data) pairs, in file order."""
    rules = json.loads(MERCHANT_BOTS.read_text(encoding="utf-8"))["rules"]
    counts = {}
    rows = []
    for rule in rules:
        kind = rule["kind"]
        index = counts.get(kind, 0)
        counts[kind] = index + 1
        rows.append((MERCHANT_BOT_BASES[kind] + index, json.dumps(rule, sort_keys=True)))
    return rows


def merchant_bots(db, template):
    """Adds the MERCHANT_BOT rule rows (idempotent; edited rows are kept)."""
    db.executemany("INSERT OR IGNORE INTO world_reference_rules VALUES('MERCHANT_BOT',?,?)", merchant_bot_rows())


# Owner rule: merchant bot stock retune (High Class gear only, useful scrolls, more quest
# materials, fixed chest price band, minimum price). Replaces only the settings and pool rows
# of the MERCHANT_BOT rules with the shipped data; spots, looks, names and messages stay.
def merchant_bot_stock(db, template):
    rows = [(rule_id, data) for rule_id, data in merchant_bot_rows()
            if json.loads(data)["kind"] in ("settings", "pool")]
    db.executemany("INSERT OR REPLACE INTO world_reference_rules VALUES('MERCHANT_BOT',?,?)", rows)


# Owner retune after in-game testing: Middle and High Class gear only (+1 and up, the only
# rows whose native tooltip prints a class), per-item fixed price bands (chests, boss quest
# materials), advert timing. Replaces only the settings and pool rows.
def merchant_bot_tuning(db, template):
    merchant_bot_stock(db, template)


# Owner retune after in-game testing: gear prices follow an item's worth (required level and
# NPC price) and its plus level, rarer high plus levels, unique items (weighted pool and
# advert messages), 42 spots (new spots are added after the shipped ones, so existing rows
# keep their ids and edited spots stay). Replaces the settings, pool and advert rows.
def merchant_bot_value(db, template):
    rows = merchant_bot_rows()
    replaced = [(rule_id, data) for rule_id, data in rows
                if json.loads(data)["kind"] in ("settings", "pool", "adverts")]
    db.executemany("INSERT OR REPLACE INTO world_reference_rules VALUES('MERCHANT_BOT',?,?)", replaced)
    spots = [(rule_id, data) for rule_id, data in rows if json.loads(data)["kind"] == "spot"]
    db.executemany("INSERT OR IGNORE INTO world_reference_rules VALUES('MERCHANT_BOT',?,?)", spots)


# Owner retune: the most valued unique jewellery (Ring of the Felankor, Rings of Life, Courage
# and Magic, Iron Necklace, Iron Belt, boss pendants and earrings, Scorpion Shield) costs
# hundreds of millions and stays rarest. Replaces only the settings and pool rows.
def merchant_bot_premium(db, template):
    merchant_bot_stock(db, template)


# Owner request: 110 merchant bots (Moradon 70, Luferson 20, El Morad 20) and merchant
# messages every 20 to 40 minutes. New spot and look rows are appended (new rule ids, existing
# rows and edited rows stay); the advert interval changes only while it still has the old
# shipped value, so an edited interval is kept. Bot ids and names are not stored.
def merchant_bots_110(db, template):
    rows = [(rule_id, data) for rule_id, data in merchant_bot_rows()
            if json.loads(data)["kind"] in ("spot", "look")]
    db.executemany("INSERT OR IGNORE INTO world_reference_rules VALUES('MERCHANT_BOT',?,?)", rows)
    row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='MERCHANT_BOT' AND rule_id=?",
                     (MERCHANT_BOT_BASES["settings"],)).fetchone()
    if row:
        settings = json.loads(row[0])
        if settings.get("kind") == "settings" and settings.get("advert_minutes") == [12, 20]:
            settings["advert_minutes"] = [20, 40]
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='MERCHANT_BOT' AND rule_id=?",
                       (json.dumps(settings, sort_keys=True), MERCHANT_BOT_BASES["settings"]))


# Owner request: hunting bots (250 server-only characters that fight monsters in Moradon,
# Luferson and El Morad). One row per rule: settings, areas, routes, looks, gear tiers, skills
# and name parts, keyed by kind (1 settings, 1000+ areas, 2000+ routes, 3000+ looks, 4000+
# gear, 5000+ skills, 6000 names). Existing and edited rows stay. See docs/re/social.md,
# "Hunting bots".
HUNT_BOTS = ROOT / "data/hunt-bots.json"
HUNT_BOT_BASES = {"settings": 1, "area": 1000, "route": 2000, "look": 3000, "gear": 4000,
                  "skill": 5000, "names": 6000}


def hunt_bot_rows():
    """The shipped rule rows as (rule_id, data) pairs, in file order."""
    rules = json.loads(HUNT_BOTS.read_text(encoding="utf-8"))["rules"]
    counts = {}
    rows = []
    for rule in rules:
        kind = rule["kind"]
        index = counts.get(kind, 0)
        counts[kind] = index + 1
        if rule.get("removed"):
            # Area ids are positions: a removed row keeps its number but is never inserted.
            continue
        rows.append((HUNT_BOT_BASES[kind] + index, json.dumps(rule, sort_keys=True)))
    return rows


def hunt_bots(db, template):
    """Adds the HUNT_BOT rule rows (idempotent; edited rows are kept)."""
    db.executemany("INSERT OR IGNORE INTO world_reference_rules VALUES('HUNT_BOT',?,?)", hunt_bot_rows())


# Owner request: hunters dress in real +n gear, use per-class attack skills on the monster, walk on
# the client's terrain and hunt in more areas (Moradon 40, Luferson 105, El Morad 105). Rows that
# still equal the previously shipped row (data/hunt-bots-051.json) are replaced by the new row of
# the same id; edited rows stay. New areas, skills and archer gear rows are appended.
HUNT_BOTS_051 = ROOT / "data/hunt-bots-051.json"


def hunt_bot_baseline(path, db):
    """Adds the shipped rows, then replaces each row that still equals the one `path` shipped."""
    legacy = {}
    counts = {}
    for rule in json.loads(path.read_text(encoding="utf-8"))["rules"]:
        index = counts.get(rule["kind"], 0)
        counts[rule["kind"]] = index + 1
        legacy[HUNT_BOT_BASES[rule["kind"]] + index] = rule
    rows = hunt_bot_rows()
    db.executemany("INSERT OR IGNORE INTO world_reference_rules VALUES('HUNT_BOT',?,?)", rows)
    for rule_id, data in rows:
        old = legacy.get(rule_id)
        if old is None:
            continue
        row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id=?",
                         (rule_id,)).fetchone()
        if row and json.loads(row[0]) == old:
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='HUNT_BOT' AND rule_id=?",
                       (data, rule_id))


def hunt_bots_looks(db, template):
    hunt_bot_baseline(HUNT_BOTS_051, db)


# Owner request: merchant bot spots that stood inside or against buildings (or on the far outer
# rows of Moradon) move to open ground around the market square. Each move is (spot index, old x,
# old z, new x, new z) in decimetres; only a row that still holds the old position is moved, so
# edited spots stay.
MERCHANT_SPOT_MOVES = (
    (6, 3370, 3980, 3300, 4020),
    (12, 3440, 4050, 3300, 4080),
    (16, 3440, 3980, 3270, 4020),
    (29, 3510, 3950, 3330, 4020),
    (47, 3300, 4370, 3270, 4080),
    (49, 3370, 4370, 3330, 4080),
    (50, 3580, 4090, 3240, 4020),
    (51, 3580, 4160, 3360, 4020),
    (55, 3580, 4020, 3240, 4080),
    (60, 3580, 4230, 3360, 4080),
    (61, 3580, 3950, 3210, 4020),
    (62, 3440, 3810, 3210, 4080),
    (63, 3300, 4440, 3390, 4080),
    (66, 3580, 4300, 3270, 4140),
    (67, 3230, 4440, 3330, 4140),
    (68, 3370, 4440, 3180, 4020),
    (69, 3580, 3880, 3180, 4080),
    (71, 3300, 3740, 3210, 4140),
    (72, 3370, 3740, 3390, 4140),
    (73, 3160, 4440, 3180, 4140),
    (74, 3440, 4440, 3420, 4140),
    (75, 3440, 3740, 3330, 3900),
    (76, 3580, 4370, 3150, 4020),
    (77, 3090, 4440, 3150, 4080),
    (78, 3510, 4440, 3270, 4200),
    (79, 3580, 3810, 3330, 4200),
    (80, 3510, 3740, 3120, 4080),
    (81, 3580, 4440, 3180, 4200),
    (98, 16290, 4090, 16290, 4100),
    (108, 16380, 4090, 16359, 4111),
    (48, 3230, 4370, 3230, 4360),
    (58, 3160, 4370, 3160, 4360),
    (64, 3090, 4370, 3090, 4360),
    (109, 16020, 3820, 16060, 3850),
)


def merchant_bot_spots(db, template):
    for index, old_x, old_z, new_x, new_z in MERCHANT_SPOT_MOVES:
        rule_id = MERCHANT_BOT_BASES["spot"] + index
        row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='MERCHANT_BOT' AND rule_id=?",
                         (rule_id,)).fetchone()
        if not row:
            continue
        spot = json.loads(row[0])
        if spot.get("kind") == "spot" and spot.get("x") == old_x and spot.get("z") == old_z:
            spot["x"], spot["z"] = new_x, new_z
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='MERCHANT_BOT' AND rule_id=?",
                       (json.dumps(spot, sort_keys=True), rule_id))


# Owner request (tier 3): hunters form server-only parties, priests heal, hunters level slowly,
# change areas, visit town, log in and out and survive restarts. Creates the runtime table of the
# hunters (a roster, never part of the world template) and ships the new settings and the heal
# skill rows: a row that still equals the previously shipped one (data/hunt-bots-053.json) is
# replaced, edited rows stay. See docs/re/social.md, "Hunting bots".
HUNT_BOTS_053 = ROOT / "data/hunt-bots-053.json"
HUNT_ROSTER_SQL = Path(__file__).resolve().parents[1] / "crates" / "reko-server" / "src" / "hunt_bots.sql"


def hunt_bots_tier3(db, template):
    db.execute(HUNT_ROSTER_SQL.read_text(encoding="utf-8"))
    hunt_bot_baseline(HUNT_BOTS_053, db)


# Owner request: natural bots, a third independent bot population of real-progression characters
# (level 1 start, only earned level, items and Noah). Creates their runtime tables (never part of
# the world template) and ships the natural-only hunting areas (three low-level Moradon areas,
# homeland areas for levels 49 to 66 and the Eslant areas up to level 80 with their gate routes).
# Existing and edited rows stay; a natural_bots table of an earlier draft gains the `spots` column.
# See docs/re/social.md, "Natural bots".
HUNT_NATURAL_SQL = Path(__file__).resolve().parents[1] / "crates" / "reko-server" / "src" / "hunt_natural.sql"


def hunt_bots_natural(db, template):
    for statement in HUNT_NATURAL_SQL.read_text(encoding="utf-8").split(";"):
        if statement.strip():
            db.execute(statement)
    columns = {row[1] for row in db.execute("PRAGMA table_info(natural_bots)")}
    if "spots" not in columns:
        db.execute("ALTER TABLE natural_bots ADD COLUMN spots TEXT NOT NULL DEFAULT ''")
    db.executemany("INSERT OR IGNORE INTO world_reference_rules VALUES('HUNT_BOT',?,?)", hunt_bot_rows())

# Owner request (tier 2): natural bots shop, upgrade, store items in an inn of their own and may
# stand as merchants. Adds the stall columns to the natural bot table and the inn table (runtime
# tables, never part of the world template). Repeatable; keeps existing rows.
NATURAL_ECONOMY_COLUMNS = {"stall_until": "INTEGER NOT NULL DEFAULT 0",
                           "stall_prices": "TEXT NOT NULL DEFAULT ''"}


def hunt_bots_natural_economy(db, template):
    for statement in HUNT_NATURAL_SQL.read_text(encoding="utf-8").split(";"):
        if statement.strip():
            db.execute(statement)
    columns = {row[1] for row in db.execute("PRAGMA table_info(natural_bots)")}
    for name, declaration in NATURAL_ECONOMY_COLUMNS.items():
        if name not in columns:
            db.execute(f"ALTER TABLE natural_bots ADD COLUMN {name} {declaration}")


def hunt_bots_natural_quests(db, template):
    for statement in HUNT_NATURAL_SQL.read_text(encoding="utf-8").split(";"):
        if statement.strip():
            db.execute(statement)


# Owner request (tier 4): natural bots found and join clans. Adds the membership table (their clan
# members have no character row, so the real clan tables cannot hold them) and the co-grinding
# table that recruiting reads. Runtime tables, never part of the world template. Repeatable.
def hunt_bots_natural_clans(db, template):
    for statement in HUNT_NATURAL_SQL.read_text(encoding="utf-8").split(";"):
        if statement.strip():
            db.execute(statement)


# Owner request (tier 6): natural bots get real builds. Their stats and skill points are computed
# from level, spec and seed, so only the spec needs re-rolling to the owner's odds (rogues 70 %
# assassin / 30 % archery, mages 80 % fire / 15 % lightning / 5 % glacier), stably from the seed.
# Every existing rogue and mage is re-rolled (same seed, same result); warriors and priests keep theirs.
# Repeatable.
def hunt_bots_natural_builds(db, template):
    if not db.execute("SELECT 1 FROM sqlite_master WHERE name='natural_bots'").fetchone():
        return
    roll = "(((seed % 100) + 100) % 100)"
    db.execute(f"UPDATE natural_bots SET spec=CASE WHEN {roll} < 70 THEN 'assassin' ELSE 'archer' END WHERE job=2")
    db.execute(f"UPDATE natural_bots SET spec=CASE WHEN {roll} < 80 THEN 'fire' WHEN {roll} < 95 THEN 'lightning' ELSE 'ice' END WHERE job=3")



# Owner request: dead hunting and natural bots get up at once (1 to 2 s) instead of lying 12 to
# 25 s. Only a settings row that still holds the shipped [12, 25] changes, so edits stay.
def hunt_bots_quick_revive(db, template):
    row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id=?",
                     (HUNT_BOT_BASES["settings"],)).fetchone()
    if not row:
        return
    settings = json.loads(row[0])
    if settings.get("kind") == "settings" and settings.get("corpse_seconds") == [12, 25]:
        settings["corpse_seconds"] = [1, 2]
        db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='HUNT_BOT' AND rule_id=?",
                   (json.dumps(settings, sort_keys=True), HUNT_BOT_BASES["settings"]))

# Owner request: natural bots also hunt the five El Morad Skeleton champions (prototype 1103) and
# every monster with nine or more spawns in a natural-bot zone (more bot spots). Adds the natural-only
# area rows after the first 50 areas (ids 1050 and up; the list was generated once from the shipped
# spawns, see docs/re/social.md). Existing and edited rows stay. Repeatable.
NATURAL_SPOT_FIRST_AREA = HUNT_BOT_BASES["area"] + 50


def natural_spots(db, template):
    rows = [row for row in hunt_bot_rows()
            if NATURAL_SPOT_FIRST_AREA <= row[0] < HUNT_BOT_BASES["route"]]
    db.executemany("INSERT OR IGNORE INTO world_reference_rules VALUES('HUNT_BOT',?,?)", rows)


# Owner request: hunting spots reviewed by the owner. 101 spots are removed (marked
# `"removed": true` in data/hunt-bots.json so every later id keeps its number), 83 get a new
# level band, 17 spots of Uruk Blade/Tron, Deruvish, Apostle and Harpy need a party of six
# (`min_party`) and 24 party-only Eslant spots are appended (ids 1247 and up). A row is only
# removed or changed while it still equals the shipped one (data/hunt-bots-063.json holds the old
# bands), so local edits stay. Repeatable.
HUNT_OWNER_063 = ROOT / "data/hunt-bots-063.json"


def owner_spots(db, template):
    plan = json.loads(HUNT_OWNER_063.read_text(encoding="utf-8"))
    areas = [rule for rule in json.loads(HUNT_BOTS.read_text(encoding="utf-8"))["rules"]
             if rule["kind"] == "area"]
    base = HUNT_BOT_BASES["area"]

    def current(rule_id):
        row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id=?",
                         (rule_id,)).fetchone()
        return json.loads(row[0]) if row else None

    for rule_id in plan["removed"]:
        shipped = dict(areas[rule_id - base])
        shipped.pop("removed", None)
        if str(rule_id) in plan["levels"]:
            shipped["level"] = plan["levels"][str(rule_id)]
        if current(rule_id) == shipped:
            db.execute("DELETE FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id=?", (rule_id,))
    for rule_id in sorted({int(key) for key in plan["levels"]} | set(plan["party_only"])):
        rule = areas[rule_id - base]
        if rule.get("removed"):
            continue
        old = dict(rule)
        old.pop("min_party", None)
        if str(rule_id) in plan["levels"]:
            old["level"] = plan["levels"][str(rule_id)]
        if current(rule_id) == old:
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='HUNT_BOT' AND rule_id=?",
                       (json.dumps(rule, sort_keys=True), rule_id))
    db.executemany("INSERT OR IGNORE INTO world_reference_rules VALUES('HUNT_BOT',?,?)",
                   [row for row in hunt_bot_rows() if base <= row[0] < HUNT_BOT_BASES["route"]])


# Owner request: a hunting spot sits on one small group of its own monsters (mostly 5; some 2 to
# 4, and a few dense spawn boxes hold 10 or more as one spot) and away from other dangerous monsters. Every spot of the owner's list is replaced by one spot
# per spawn group of its monsters (adjacent small groups merged, rare bosses ignored as neighbours),
# keeping its level band, nation, `min_party` and monsters; spots that stand beside other aggressive
# monsters of its level are dropped while a safe one is left. The old rows are marked
# `"removed": true` in data/hunt-bots.json (so every id keeps its number) and the new rows are
# appended (ids 1271 and up); data/hunt-bots-064.json maps each old id to its new ones. Seeded
# hunters are capped at a spot's monster count; the rest move to spots of the same zone and nation
# within 5 levels (a spot left without one is natural-only). Only a
# row that still equals the shipped one (or the one before migration 063) is replaced; a customised
# spot stays and gets no new spots. Bots saved in a replaced spot choose a new one (areas are
# saved by name). Repeatable.
HUNT_SPLIT_064 = ROOT / "data/hunt-bots-064.json"


def split_spots(db, template):
    plan = json.loads(HUNT_SPLIT_064.read_text(encoding="utf-8"))["parents"]
    owner = json.loads(HUNT_OWNER_063.read_text(encoding="utf-8"))
    areas = [rule for rule in json.loads(HUNT_BOTS.read_text(encoding="utf-8"))["rules"]
             if rule["kind"] == "area"]
    base = HUNT_BOT_BASES["area"]
    legacy = {}
    for path in (HUNT_BOTS_051, HUNT_BOTS_053):
        old_areas = [rule for rule in json.loads(path.read_text(encoding="utf-8"))["rules"] if rule["kind"] == "area"]
        for index, rule in enumerate(old_areas):
            legacy.setdefault(base + index, []).append(rule)

    def current(rule_id):
        row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id=?",
                         (rule_id,)).fetchone()
        return json.loads(row[0]) if row else None

    def delete(rule_id):
        db.execute("DELETE FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id=?", (rule_id,))

    for parent, children in plan.items():
        rule_id = int(parent)
        listed = areas[rule_id - base]
        shipped = {key: value for key, value in listed.items() if key != "removed"}
        before_063 = dict(shipped)
        if parent in owner["levels"]:
            before_063["level"] = owner["levels"][parent]
        if rule_id in owner["party_only"]:
            before_063.pop("min_party", None)
        row = current(rule_id)
        # A save that still holds an older shipped row (migrations 051 and 053 only replace
        # rows the file still lists) counts as unedited too.
        if row in (shipped, before_063, *legacy.get(rule_id, ())):
            delete(rule_id)
            db.executemany("INSERT OR IGNORE INTO world_reference_rules VALUES('HUNT_BOT',?,?)",
                           [(child, json.dumps(areas[child - base], sort_keys=True)) for child in children
                            if not areas[child - base].get("removed")])
        elif row is not None and row != listed:
            # A customised spot stays as it is: its new spots (a save that already received
            # them) go away while they are still the shipped ones.
            for child in children:
                if current(child) == areas[child - base]:
                    delete(child)


# Owner request: bots stood at spots with nothing to fight and party members came to a spot one
# by one and died. Spots that hold at most two monsters (a bot or a party has nothing to share) are
# removed (`"removed": true` in data/hunt-bots.json, ids keep their numbers), and every spot whose
# band starts at level 40 or later needs a party of four (`min_party`; the six-member spots stay).
# Seeded hunters of a removed spot move to a spot of the same zone and nation with room ("hunters" holds the
# old counts), so the head counts stay. data/hunt-bots-066.json lists the ids. A row is only removed or changed while it still equals the
# shipped one, so local edits stay. Repeatable.
HUNT_PARTY_066 = ROOT / "data/hunt-bots-066.json"


def party_spots(db, template):
    plan = json.loads(HUNT_PARTY_066.read_text(encoding="utf-8"))
    areas = [rule for rule in json.loads(HUNT_BOTS.read_text(encoding="utf-8"))["rules"]
             if rule["kind"] == "area"]
    base = HUNT_BOT_BASES["area"]

    def current(rule_id):
        row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id=?",
                         (rule_id,)).fetchone()
        return json.loads(row[0]) if row else None

    for rule_id in plan["removed"]:
        shipped = {key: value for key, value in areas[rule_id - base].items() if key != "removed"}
        if current(rule_id) == shipped:
            db.execute("DELETE FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id=?", (rule_id,))
    for rule_id in sorted(set(plan["party4"]) | {int(key) for key in plan["hunters"]}):
        rule = areas[rule_id - base]
        old = dict(rule)
        if rule_id in plan["party4"]:
            old.pop("min_party")
        if str(rule_id) in plan["hunters"]:
            old["hunters"] = plan["hunters"][str(rule_id)]
        if current(rule_id) == old:
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='HUNT_BOT' AND rule_id=?",
                       (json.dumps(rule, sort_keys=True), rule_id))


# Owner request: about 22 natural bots, most on Death Knight quests, crowded the one Luferson Death
# Knight spot while three other Death Knight spawn groups of Luferson had no spot. Three natural-only
# spots are appended for them (ids 1592 to 1594, band and `min_party` of the Luferson Death Knight
# Hall spot), so quest crowds spread. The owner keeps the spot list curated: other spawn groups
# without a spot are left out on purpose. Only missing rows are inserted, so local edits stay.
# Repeatable.
HUNT_UNCOVERED_FIRST = HUNT_BOT_BASES["area"] + 592


def death_knight_spots(db, template):
    rows = [row for row in hunt_bot_rows()
            if HUNT_UNCOVERED_FIRST <= row[0] < HUNT_UNCOVERED_FIRST + 3]
    db.executemany("INSERT OR IGNORE INTO world_reference_rules VALUES('HUNT_BOT',?,?)", rows)


# Owner: bots must finish their armour and weapon quests. Ten quest monsters
# (Dark Eyes, Skeleton, Lard Orc, Scolar, Kongau, Burning Skeleton) had no
# spot of the quest's nation, so those quests were never taken.
HUNT_QUEST_SPOTS = (HUNT_UNCOVERED_FIRST + 3, 10)


def quest_spots(db, template):
    first, count = HUNT_QUEST_SPOTS
    rows = [row for row in hunt_bot_rows() if first <= row[0] < first + count]
    db.executemany("INSERT OR IGNORE INTO world_reference_rules VALUES('HUNT_BOT',?,?)", rows)


# Owner rule (073): Burning Skeletons spawn over about 100 by 100 metres, so their
# spots cover the whole field (rule offset: old radius), and Karus gets the second
# field, beside the Death Knights. All three serve the quest only, they are no
# grinding spots. Owner-edited radii stay.
BURNING_SKELETON_SPOTS = {HUNT_UNCOVERED_FIRST + 11: 35, HUNT_UNCOVERED_FIRST + 12: 30}
BURNING_SKELETON_NEW_SPOT = HUNT_UNCOVERED_FIRST + 13


def burning_skeleton_spots(db, template):
    rows = dict(hunt_bot_rows())
    for rule_id, old in BURNING_SKELETON_SPOTS.items():
        row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id=?",
                         (rule_id,)).fetchone()
        if row and json.loads(row[0]).get("radius") == old:
            data = {**json.loads(row[0]), "radius": json.loads(rows[rule_id])["radius"], "quest": True}
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='HUNT_BOT' AND rule_id=?",
                       (json.dumps(data, ensure_ascii=False, separators=(",", ":")), rule_id))
    db.execute("INSERT OR IGNORE INTO world_reference_rules VALUES('HUNT_BOT',?,?)",
               (BURNING_SKELETON_NEW_SPOT, rows[BURNING_SKELETON_NEW_SPOT]))


# 074: Lard Orcs spawn in two fields side by side; the 30 m spots held about half of
# them. The spots now cover both (rule offset: old radius). Owner-edited radii stay.
LARD_ORC_SPOTS = {HUNT_UNCOVERED_FIRST + 6: 30, HUNT_UNCOVERED_FIRST + 7: 30}


def lard_orc_spots(db, template):
    rows = dict(hunt_bot_rows())
    for rule_id, old in LARD_ORC_SPOTS.items():
        row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id=?",
                         (rule_id,)).fetchone()
        if row and json.loads(row[0]).get("radius") == old:
            data = {**json.loads(row[0]), "radius": json.loads(rows[rule_id])["radius"]}
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='HUNT_BOT' AND rule_id=?",
                       (json.dumps(data, ensure_ascii=False, separators=(",", ":")), rule_id))


# Owner rule (071): the Kekuri Ring stays the only unique an ordinary monster drops:
# 1 in 3000 from a basic Kecoon (3/10000, the nearest the 1/10000 table allows),
# 1 in 2500 from a Kecoon captain, and the rest in between. Rows still at the
# 031 value (10) change; owner-edited rows and the Kekurikekukaka boss stay.
KECOON_RING_CHANCE = {**{t: 3 for t in KECOON_DROP_TABLES},
                      **{t: 4 for t in (109, 112, 159, 113, 114, 115)}}


def kecoon_ring_owner_rates(db, template):
    db.executemany("UPDATE world_drop_rules SET chance=? WHERE item=? AND drop_id=? AND chance=10",
                   [(chance, KEKURI_RING, table) for table, chance in KECOON_RING_CHANCE.items()])


# Owner rule (072): Burning Skeletons' item group 20777 (stat accessories, coins and
# keys, 1 of 30 each) gives each item once in 1000 kills in El Morad (3601) and
# Karus (3651) and once in 500 in Desperation Abyss (3671). Only the source 1000 changes.
BURNING_SKELETON_GROUP_CHANCE = {3601: 300, 3651: 300, 3671: 600}


def burning_skeleton_group(db, template):
    db.executemany("UPDATE world_drop_rules SET chance=? WHERE drop_id=? AND slot=1 AND item=20777 AND chance=1000",
                   [(chance, table) for table, chance in BURNING_SKELETON_GROUP_CHANCE.items()])


# Owner rule (075): the Scorpion Side polearm (155550255) is the only unique weapon in
# play without upgrade rows, and class 0 keeps it off the anvil. It gets class 3 and
# the rows of the other uniques: an Elemental Scroll makes it +1, the usual scrolls
# follow. Rates are those of the other uniques. Existing rows stay.
SCORPION_SIDE, SCORPION_FIRST_RULE = 155550255, 104772
SCORPION_UPGRADES = (
    [(50255, scroll, 10000, 6) for scroll in (379020000, 379025000)]
    + [(50261 + i, 379021000, rate, 1)
       for i, rate in enumerate((10000, 10000, 8000, 7000, 5000, 2500, 500, 100, 100))]
    + [(50261 + i, 379016000, rate, 1) for i, rate in enumerate((10000, 5000, 2500, 1225))])


# Owner rule: an ordinary monster drops any one high class item (item class 3) in about 0.33 % of
# its kills, the Harpies their Mirage Dagger in 0.99 %. Direct slots get that chance; a group slot
# is lowered until its commonest high class item is there, two such slots together. Bosses keep
# theirs. (drop_id, slot, item or group, shipped chance, new chance)
HIGH_CLASS_DROPS = (
    (1302, 2, 136110001, 90, 33), (1303, 2, 136110001, 100, 33), (1352, 2, 136110001, 90, 33),
    (1353, 2, 136110001, 100, 33), (1694, 2, 121210001, 75, 33), (1721, 2, 156110001, 1500, 33),
    (1722, 2, 156110001, 1800, 33), (1741, 2, 156110001, 1500, 33), (1742, 2, 156110001, 1800, 33),
    (1771, 2, 156110001, 1500, 33), (1772, 2, 156110001, 1800, 33), (2052, 1, 22000, 1200, 990),
    (2101, 2, 181010001, 75, 33), (2102, 2, 181010001, 150, 33), (2122, 2, 181010001, 150, 33),
    (2151, 2, 181010001, 75, 33), (2152, 2, 181010001, 150, 33), (2201, 2, 111110001, 500, 99),
    (2202, 2, 111110001, 500, 99), (2221, 2, 111110001, 500, 99), (2222, 2, 111110001, 500, 99),
    (2251, 2, 111110001, 500, 99), (2252, 2, 111110001, 500, 99), (2401, 1, 22400, 1500, 990),
    (2402, 1, 22400, 1800, 990), (2421, 1, 22400, 1500, 990), (2422, 1, 22400, 1800, 990),
    (2451, 1, 22400, 1500, 990), (2452, 1, 22400, 1800, 990), (3051, 1, 3004, 1200, 495),
    (3054, 1, 3004, 600, 495), (6911, 2, 136110001, 100, 33), (6913, 2, 181010001, 75, 33),
    (6915, 2, 156110001, 1500, 33), (6916, 1, 22000, 1200, 990), (6917, 2, 181010001, 150, 33),
    (6918, 2, 156110001, 1800, 33), (6919, 2, 111110001, 500, 99), (6921, 1, 22400, 1500, 990),
    (6922, 1, 22400, 1800, 990), (6923, 1, 3004, 2700, 495), (6928, 2, 111110001, 500, 99),
    (7001, 1, 7001, 1000, 330), (7015, 0, 3001, 4000, 247), (7015, 1, 7001, 4000, 165),
    (7015, 2, 181010001, 1000, 33), (7016, 0, 3002, 4000, 330), (7016, 1, 7001, 4000, 330),
    (7016, 2, 156110001, 1000, 33), (7017, 1, 3002, 1000, 247), (7017, 2, 111110001, 1000, 33),
    (8004, 0, 9092, 2500, 82), (8004, 2, 181110001, 1000, 33), (8005, 0, 3001, 1000, 330),
    (8005, 1, 2400, 1000, 660), (8006, 0, 3002, 1000, 247), (8006, 1, 2400, 1000, 742),
    (8007, 2, 111210001, 500, 33), (8008, 0, 3001, 4000, 495), (8008, 2, 156210001, 500, 33),
    (8012, 2, 111210001, 500, 33), (8013, 0, 3001, 4000, 495), (8013, 2, 156210001, 500, 33),
    (8014, 0, 3001, 1000, 330), (8014, 1, 2400, 1000, 660), (8016, 0, 3002, 1000, 247),
    (8016, 1, 2400, 1000, 742), (8017, 0, 3004, 1000, 495), (8017, 1, 7001, 1000, 330),
)


def high_class_drops(db, template):
    """High class drops of ordinary monsters: shipped chance -> new one (only rows still at it)."""
    for drop_id, slot, item, old, new in HIGH_CLASS_DROPS:
        db.execute("UPDATE world_drop_rules SET chance=? WHERE drop_id=? AND slot=? AND item=? AND chance=?",
                   (new, drop_id, slot, item, old))


# 077: Eslant spots whose bots lost more experience to deaths than they won, measured level by
# level in simulations of whole parties (docs/re/social.md, "Eslant"). They open at the level
# parties live there: (rule, old band). A row still at the shipped band changes; edited ones stay.
ESLANT_SPOT_LEVELS = {**{rule: [62, 73] for rule in (1566, 1567)},
                      **{rule: [65, 80] for rule in (1568, 1569, 1581, 1582)},
                      **{rule: [60, 70] for rule in (1572, 1573, 1574, 1585, 1586, 1587)}}


def eslant_spot_levels(db, template):
    rows = dict(hunt_bot_rows())
    for rule_id, old in ESLANT_SPOT_LEVELS.items():
        row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id=?",
                         (rule_id,)).fetchone()
        if row and json.loads(row[0]).get("level") == old:
            data = {**json.loads(row[0]), "level": json.loads(rows[rule_id])["level"]}
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='HUNT_BOT' AND rule_id=?",
                       (json.dumps(data, sort_keys=True), rule_id))


# 078, owner rule: how often monsters drop the Blessed Upgrade Scroll. Meganthereon (Ardream) half
# as often, 0.5 %; Doom Soldier and Dark Knight 1 % instead of 3.3 %; Ronark Land's Apostle of
# Piercing Cold 3 % instead of 5 %. The first three drop it out of group 300, a third of which it
# is. They get groups of their own with fewer of it and empty places instead, so their other
# scrolls stay as frequent. Edited rows stay.
BLESSED_SCROLL, SCROLL_GROUP = 379021000, 300
BLESSED_GROUPS = {30300: 5, 30301: 3}  # group -> Blessed Upgrade Scrolls among its 30 places
# (drop_id, shipped chance, new group)
BLESSED_GROUP_DROPS = ((611, 300, 30300), (6924, 300, 30300), (8007, 1000, 30301),
                       (8008, 1000, 30301), (8012, 1000, 30301), (8013, 1000, 30301))
BLESSED_APOSTLE = (8014, 500, 300)  # drop_id, shipped chance, new one


def blessed_scroll_drops(db, template):
    others = [379025000, 379034000, 379035000, 379022000, 379023000,
              379024000, 379030000, 379031000, 379032000, 379033000]
    for group, blessed in BLESSED_GROUPS.items():
        if not db.execute("SELECT 1 FROM world_drop_groups WHERE group_id=?", (group,)).fetchone():
            items = others * 2 + [BLESSED_SCROLL] * blessed
            items += [0] * (30 - len(items))
            db.executemany("INSERT INTO world_drop_groups VALUES(?,?,?)",
                           [(group, slot, item) for slot, item in enumerate(items)])
    for drop_id, chance, group in BLESSED_GROUP_DROPS:
        db.execute("UPDATE world_drop_rules SET item=? WHERE drop_id=? AND slot=1 AND item=? AND chance=?",
                   (group, drop_id, SCROLL_GROUP, chance))
    drop_id, old, new = BLESSED_APOSTLE
    db.execute("UPDATE world_drop_rules SET chance=? WHERE drop_id=? AND slot=2 AND item=? AND chance=?",
               (new, drop_id, BLESSED_SCROLL, old))


def scorpion_side_upgrades(db, template):
    db.execute("UPDATE world_upgrade_item_types SET item_class=3 WHERE item_id=? AND item_class=0",
               (SCORPION_SIDE,))
    for index, (origin, scroll, rate, delta) in enumerate(SCORPION_UPGRADES, SCORPION_FIRST_RULE):
        plus = 0 if delta == 6 else origin - 50260
        row = {"nIndex": index, "nNPCNum": 5001, "strName": "Unique Weapon Upgrade (Scorpion Scythe)",
               "strNote": f"(+{plus} -> +{plus + 1})", "nOriginType": 8, "nOriginItem": origin,
               "nReqItem1": scroll, **{f"nReqItem{i}": 0 for i in range(2, 9)},
               "nReqNoah": 250000, "bRateType": 3, "nGenRate": rate, "nGiveItem": delta}
        db.execute("INSERT OR IGNORE INTO world_reference_rules VALUES('ITEM_UPGRADE',?,?)",
                   (index, json.dumps({k: str(v) for k, v in row.items()})))


# Owner: the Keilan of prototype 256 carries 13,420 HP where the original has
# 1,610 (the other Keilan row, 206, is right). Only an untouched value changes.
KEILAN_PROTOTYPE, KEILAN_WRONG_HP, KEILAN_HP = 256, 13420, 1610


def keilan_hp(db, template):
    row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='MONSTER_TEMPLATE' AND rule_id=?",
                     (KEILAN_PROTOTYPE,)).fetchone()
    if row:
        data = json.loads(row[0])
        if data.get("hp") == KEILAN_WRONG_HP:
            data["hp"] = KEILAN_HP
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='MONSTER_TEMPLATE' AND rule_id=?",
                       (json.dumps(data), KEILAN_PROTOTYPE))
    if {"hp", "prototype"} <= set(columns(db, "world_spawns")):
        db.execute("UPDATE world_spawns SET hp=? WHERE prototype=? AND hp=?",
                   (KEILAN_HP, KEILAN_PROTOTYPE, KEILAN_WRONG_HP))


# Merchant messages: the five stock lines of 4001 become a varied mix of
# English and (ASCII-typed) Turkish market calls, as players write them.
# Only an unedited list is replaced.
ADVERTS_RULE = 4001
ADVERTS_OLD_ANY = ["Fresh stock, fair prices!", "Come and take a look!", "Best deals in town",
                   "Everything must go", "Honest prices, quality goods"]
ADVERTS_MORE = {
    "any": [
        "Fresh stock, fair prices!", "Come and take a look!", "Best deals in town",
        "Everything must go", "Honest prices, quality goods",
        "Batan geminin mallari!", "Gel vatandas gel, ucuz mal!", "Kelepir burada, kacirma",
        "Bakmak bedava, gel gor", "Ne ararsan var, gel bak", "Zarar ama olsun, hepsi satilik",
        "Esnaf dostu fiyatlar", "Son firsat, mallar bitiyor", "Pazarlik yok, fiyat dibinde",
        "Hayirli olsun, bereketli mal", "Gel abla gel abi, ucuz ucuz",
        "Closing down sale, all must go", "No haggling, prices already low",
        "Cheaper than the NPC, I swear", "Leftovers from a good hunt",
        "Clearing my bank, grab a bargain", "Fair trade, no scams here",
        "Loot from the field, priced to go", "Bags full, prices low",
    ],
    "equipment": ["Silah zirh ne lazimsa burada", "Gear that saw real fights", "Temiz ekipman, uygun fiyat"],
    "high_plus": ["Yuksek arti esyalar burada", "Upgraded with luck, sold with love", "Basilmis esya, risk bende"],
    "materials": ["Quest mallari tane tane", "Monster parts, fresh off the hunt", "Gorev esyasi arayan gelsin"],
    "scrolls": ["Kagit lazim mi? Burada", "Scrolls cheaper than the shop", "Basma kagidi bol bol"],
    "uniques": ["Unique takilar, gel bak", "Rare rings for the brave", "Nadir takilar uygun fiyat"],
    "chests": ["Sansini dene, kutu al", "Open one, maybe get rich"],
    "fragments": ["Nadir parcalar burada", "Fragments for the bold"],
}


def merchant_adverts_varied(db, template):
    row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='MERCHANT_BOT' AND rule_id=?",
                     (ADVERTS_RULE,)).fetchone()
    if not row:
        return
    data = json.loads(row[0])
    if data.get("any") != ADVERTS_OLD_ANY:
        return
    for key, lines in ADVERTS_MORE.items():
        have = data.get(key, [])
        data[key] = have + [line for line in lines if line not in have]
    db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='MERCHANT_BOT' AND rule_id=?",
               (json.dumps(data), ADVERTS_RULE))

# The old rule is retained so locally edited word lists and already migrated
# databases are not overwritten, or renamed a second time.
HUNT_NAMES_060 = ROOT / "data/hunt-bot-names-060.json"


def hunt_bots_varied_names(db, template):
    rule_id = HUNT_BOT_BASES["names"]
    row = db.execute(
        "SELECT data FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id=?",
        (rule_id,),
    ).fetchone()
    previous = json.loads(HUNT_NAMES_060.read_text(encoding="utf-8"))
    if not row or json.loads(row[0]) != previous:
        return
    data = dict(hunt_bot_rows())[rule_id]
    db.execute(
        "UPDATE world_reference_rules SET data=? WHERE table_name='HUNT_BOT' AND rule_id=?",
        (data, rule_id),
    )
    styles = json.loads(data)
    handles = styles["handles"]
    words = styles["english"]
    tables = {row[0] for row in db.execute("SELECT name FROM sqlite_master WHERE type='table'")}
    rosters = [name for name in ("hunt_bots", "natural_bots") if name in tables]
    reserved = set()
    if "lobby_characters" in tables:
        reserved.update(row[0].lower() for row in db.execute("SELECT name FROM lobby_characters"))
    player_names = reserved.copy()
    if "character_friends" in tables:
        reserved.update(row[0].lower() for row in db.execute("SELECT friend FROM character_friends"))
    names = sorted({row[0].lower() for table in rosters for row in db.execute(f"SELECT name FROM {table}")})
    reserved.update(names)
    mapping = {}
    # Keep roughly a third of the original identities. The others receive
    # unique neutral or English handles from the same word list as new bots.
    for name in names:
        hashed = int.from_bytes(hashlib.sha256(name.encode("utf-8")).digest(), "big")
        if name in player_names or hashed % 100 >= 65:
            continue
        start = (hashed // 100) % len(handles)
        base = handles[start]
        candidate = None
        for offset in range(len(handles)):
            handle = handles[(start + offset) % len(handles)]
            if 4 <= len(handle) <= 20 and handle.lower() not in reserved:
                candidate = handle
                break
        if candidate is None:
            # The standalone handles eventually fill up in large rosters.
            # Try combinations before falling back to numbered names.
            for offset in range(32):
                a = words[(hashed // 10000 + offset) % len(words)]
                b = words[(hashed // 1000000 + offset * 17) % len(words)]
                combined = a + b
                if a != b and len(combined) <= 20 and combined.lower() not in reserved:
                    candidate = combined
                    break
        if candidate is None:
            serial = 0
            while True:
                serial += 1
                number = str((hashed // len(handles)) % 10000 + serial)
                candidate = base[:20-len(number)] + number
                if len(candidate) >= 4 and candidate.lower() not in reserved:
                    break
        reserved.add(candidate.lower())
        mapping[name] = candidate
    if not mapping:
        return
    db.execute("CREATE TEMP TABLE bot_name_changes (old TEXT PRIMARY KEY COLLATE NOCASE, new TEXT NOT NULL COLLATE NOCASE UNIQUE)")
    db.executemany("INSERT INTO bot_name_changes VALUES (?,?)", mapping.items())
    # New names do not collide with any existing bot, player, or friend.
    # Update every name-keyed row without deleting the character's progress.
    for table in rosters + ["natural_bot_items", "natural_bot_inn", "natural_bot_quests", "natural_bot_clans"]:
        if table in tables:
            db.execute(f"""UPDATE {table} SET name=(SELECT new FROM bot_name_changes WHERE old={table}.name COLLATE NOCASE)
                           WHERE name COLLATE NOCASE IN (SELECT old FROM bot_name_changes)""")
    if "character_friends" in tables:
        db.execute("""UPDATE character_friends SET friend=(SELECT new FROM bot_name_changes WHERE old=friend COLLATE NOCASE)
                      WHERE friend COLLATE NOCASE IN (SELECT old FROM bot_name_changes)""")
    if "natural_bot_pals" in tables:
        # Pairs are sorted lowercase names, so a rename may reverse either pair.
        db.execute("""CREATE TEMP TABLE renamed_bot_pals AS
                      SELECT lower(coalesce(x.new, p.a)) AS a,
                             lower(coalesce(y.new, p.b)) AS b, p.seconds
                      FROM natural_bot_pals p
                      LEFT JOIN bot_name_changes x ON x.old=p.a
                      LEFT JOIN bot_name_changes y ON y.old=p.b""")
        db.execute("DELETE FROM natural_bot_pals")
        db.execute("""INSERT INTO natural_bot_pals SELECT min(a,b),max(a,b),seconds
                      FROM renamed_bot_pals""")
        db.execute("DROP TABLE renamed_bot_pals")
    db.execute("DROP TABLE bot_name_changes")


# Owner request: natural bots follow a class target (warrior 25 %, rogue 33 %, mage 23 %,
# priest 19 %). The look rows (race and class pairs, ids 3000 and up) get the new weights, which
# split each class over its races; a row is only changed while it still equals the shipped one.
# The natural bots below level 20 are deleted so the share of the target classes recovers (the
# owner approved it): every `natural_*` row of theirs, their clan membership (a leader's place
# passes to an assistant, else the highest level; an empty clan without players ends, as in
# `hunt_clans.rs`), their pairs and friend entries. Names are only reserved by these rows.
# Repeatable.
NATURAL_LOOK_WEIGHTS_OLD = {3000: 3, 3001: 3, 3002: 2, 3003: 2, 3004: 1, 3005: 1, 3006: 3,
                            3007: 2, 3008: 2, 3009: 2, 3010: 2, 3011: 1, 3012: 2, 3013: 1}
NATURAL_MIN_LEVEL = 20


def natural_classes(db, template):
    shipped = {rule_id: json.loads(data) for rule_id, data in hunt_bot_rows()
               if HUNT_BOT_BASES["look"] <= rule_id < HUNT_BOT_BASES["gear"]}
    for rule_id, old_weight in NATURAL_LOOK_WEIGHTS_OLD.items():
        row = db.execute("SELECT data FROM world_reference_rules WHERE table_name='HUNT_BOT' AND rule_id=?",
                         (rule_id,)).fetchone()
        rule = shipped.get(rule_id)
        if not row or not rule:
            continue
        current = json.loads(row[0])
        if current == dict(rule, weight=old_weight):
            db.execute("UPDATE world_reference_rules SET data=? WHERE table_name='HUNT_BOT' AND rule_id=?",
                       (json.dumps(rule, sort_keys=True), rule_id))
    tables = {row[0] for row in db.execute("SELECT name FROM sqlite_master WHERE type='table'")}
    if "natural_bots" not in tables:
        return
    removed = [row[0] for row in db.execute(
        "SELECT name FROM natural_bots WHERE level<? ORDER BY name COLLATE NOCASE", (NATURAL_MIN_LEVEL,))]
    levels = {row[0].lower(): row[1] for row in db.execute("SELECT name,level FROM natural_bots")}
    for name in removed:
        if "natural_bot_clans" in tables and "clans" in tables:
            membership = db.execute("SELECT clan_id,fame FROM natural_bot_clans WHERE name=?", (name,)).fetchone()
            if membership:
                clan, fame = membership
                db.execute("DELETE FROM natural_bot_clans WHERE name=?", (name,))
                rest = db.execute("SELECT name,fame FROM natural_bot_clans WHERE clan_id=?", (clan,)).fetchall()
                if not rest:
                    players = 0
                    if "clan_members" in tables:
                        players = db.execute("SELECT count(*) FROM clan_members WHERE clan_id=?", (clan,)).fetchone()[0]
                    if players == 0:
                        db.execute("DELETE FROM clans WHERE id=?", (clan,))
                elif fame == 1:
                    leader = min(rest, key=lambda m: (m[1] != 2, -levels.get(m[0].lower(), 0), m[0].lower()))
                    db.execute("UPDATE natural_bot_clans SET fame=1 WHERE name=?", (leader[0],))
        for table in ("natural_bot_items", "natural_bot_inn", "natural_bot_quests", "natural_bot_clans"):
            if table in tables:
                db.execute(f"DELETE FROM {table} WHERE name=?", (name,))
        if "natural_bot_pals" in tables:
            db.execute("DELETE FROM natural_bot_pals WHERE a=? OR b=?", (name, name))
        if "character_friends" in tables:
            db.execute("DELETE FROM character_friends WHERE friend=?", (name,))
        db.execute("DELETE FROM natural_bots WHERE name=?", (name,))


# Append new revisions in order; never rename/replay an already shipped revision.
MIGRATIONS = ((REVISION, delos), ('002-mage-combat-travel', mage_travel),
              ('003-combat-zone-population', combat_zones), ('004-transformations', transformations),
              ('005-suppression-loot', suppression_loot), ('006-zone-metadata', zone_names),
              ('007-potion-balance', potion_balance), ('008-skill-type1-damage', skill_type1_damage),
              ('009-monster-magic', monster_magic), ('010-accessory-compound', accessory_compound),
              ('011-world-events', world_events), ('012-quest-corrections', quest_corrections),
              ('013-siege-schedule', siege_schedule),
              ('014-quest-content', quest_content), ('015-border-defence-war', border_defence),
              ('016-border-defence-owner-rules', border_defence_owner),
              ('017-border-defence-monuments', border_defence_monuments),
              ('018-border-defence-monument-hp', border_defence_monument_hp),
              ('019-border-defence-monument-hp-4x', border_defence_monument_hp_4x),
              ('020-border-defence-monument-hp-2x', border_defence_monument_hp_2x),
              ('021-patrol-routes', patrol_routes),
              ('022-armour-set-bonuses', armour_set_bonuses), ('023-letters', letters),
              ('024-monster-evasion', monster_evasion), ('025-neutral-sources', neutral_sources),
              ('026-item-seal', item_seal), ('027-online-characters', online_characters),
              ('028-armour-shop-tiers', armour_shop_tiers),
              ('029-clan-fund', clan_fund), ('030-weapon-shop-grades', weapon_shop_grades),
              ('031-kecoon-kekuri-ring', kecoon_kekuri_ring),
              ('032-sundries-shop-items', sundries_shop_items),
              ('033-orc-talisman-drop', orc_talisman_drop),
              ('034-clan-marks', clan_marks), ('035-accessory-recipes', accessory_recipes),
              ('036-monster-loot', monster_loot),
              ('037-war-service-respawn', war_service_respawn),
              ('038-bdw-winner-np', bdw_winner_np),
              ('039-bdw-reward-restore', bdw_reward_restore),
              ('040-troll-generated-drop', troll_generated_drop),
              ('041-bdw-monument-decay', bdw_monument_decay),
              ('042-item-requirements', item_requirements),
              ('043-scholar-cardinal-generated-drop', scholar_cardinal_generated_drop),
              ('044-harpy-dagger-drop', harpy_dagger_drop),
              ('045-merchant-bots', merchant_bots),
              ('046-merchant-bot-stock', merchant_bot_stock),
              ('047-merchant-bot-tuning', merchant_bot_tuning),
              ('048-merchant-bot-value', merchant_bot_value),
              ('049-merchant-bot-premium', merchant_bot_premium),
              ('050-merchant-bots-110', merchant_bots_110),
              ('051-hunt-bots', hunt_bots),
              ('052-hunt-bots-looks', hunt_bots_looks),
              ('053-merchant-bot-spots', merchant_bot_spots),
              ('054-hunt-bots-lives', hunt_bots_tier3),
              ('055-hunt-bots-natural', hunt_bots_natural),
              ('056-natural-economy', hunt_bots_natural_economy),
              ('057-natural-quests', hunt_bots_natural_quests),
              ('058-natural-clans', hunt_bots_natural_clans),
              ('059-natural-builds', hunt_bots_natural_builds),
              ('060-hunt-bots-quick-revive', hunt_bots_quick_revive),
              ('061-hunt-bot-varied-names', hunt_bots_varied_names),
              ('062-natural-spots', natural_spots),
              ('063-owner-spots', owner_spots),
              ('064-split-spots', split_spots),
              ('065-natural-classes', natural_classes),
              ('066-party-spots', party_spots),
              ('067-death-knight-spots', death_knight_spots),
              ('068-keilan-hp', keilan_hp),
              ('069-merchant-adverts-varied', merchant_adverts_varied),
              ('070-quest-spots', quest_spots),
              ('071-kecoon-ring-owner-rates', kecoon_ring_owner_rates),
              ('072-burning-skeleton-group', burning_skeleton_group),
              ('073-burning-skeleton-spots', burning_skeleton_spots),
              ('074-lard-orc-spots', lard_orc_spots),
              ('075-scorpion-side-upgrades', scorpion_side_upgrades),
              ('076-high-class-drops', high_class_drops),
              ('077-eslant-spot-levels', eslant_spot_levels),
              ('078-blessed-scroll-drops', blessed_scroll_drops))


def migrate_content(db, template=None):
    db.execute("CREATE TABLE IF NOT EXISTS reko_content_migrations (revision TEXT PRIMARY KEY, applied_at TEXT NOT NULL)")
    revisions = {r[0] for r in db.execute("SELECT revision FROM reko_content_migrations")}
    if revisions - {revision for revision, _ in MIGRATIONS}:
        raise ValueError("Save has newer/unknown content migrations; update the checkout first.")
    for revision, apply in MIGRATIONS:
        if revision not in revisions:
            apply(db, template)
            db.execute("INSERT INTO reko_content_migrations VALUES (?,?)", (revision, datetime.now().isoformat()))


def status(path):
    if not path.exists():
        return ["No save yet: update creates it from data/world-template.json."]
    with connect(path, True) as db:
        verify(db)
        version = db.execute("PRAGMA user_version").fetchone()[0]
        if version > SCHEMA:
            raise ValueError(f"Schema {version} is newer than supported {SCHEMA}; update the checkout.")
        names = {r[0] for r in db.execute("SELECT name FROM sqlite_master WHERE type='table'")}
        issues = [] if version == SCHEMA else [f"Schema upgrade needed: {version} -> {SCHEMA}"]
        revisions = {r[0] for r in db.execute("SELECT revision FROM reko_content_migrations")} if "reko_content_migrations" in names else set()
        if revisions - {revision for revision, _ in MIGRATIONS}:
            raise ValueError("Unknown content migrations; update the checkout.")
        for revision, _ in MIGRATIONS:
            if revision not in revisions:
                issues.append(f"Content migration needed: {revision}")
        if set(TABLES) <= names:
            issues.extend(readiness(db))
        else:
            issues.append("Schema/world tables are incomplete.")
        if not (ROOT / "logs" / INPUTS[0]).is_file():
            issues.append("Local combat coefficients are missing; provide the world template or reference CSV.")
        return issues


def export_template(source, output, replace=False):
    if source.resolve() == output.resolve() or (output.exists() and not replace):
        raise ValueError("Template output must be a new file (or pass --replace), separate from the save.")
    with connect(source, True) as db:
        db.execute("BEGIN")
        verify(db)
        issues = readiness(db)
        if issues:
            raise ValueError("Cannot export incomplete world: " + "; ".join(issues))
        tables = {}
        for name in TABLES:
            names = columns(db, name)
            order = ", ".join(f'"{column}"' for column in names)
            # A stable row order keeps template diffs limited to real changes.
            tables[name] = {"columns": names, "rows": list(db.execute(f'SELECT * FROM "{name}" ORDER BY {order}'))}
        # Never select account, character, clan, grant, password or migration tables.
        inputs = {}
        for name in INPUTS:
            path = ROOT / "logs" / name
            if path.is_file():
                inputs[name] = path.read_text(encoding="utf-8-sig")
        if INPUTS[0] not in inputs:
            raise ValueError("Combat coefficients are required for a usable world template.")
        payload = dict(format=1, schema=SCHEMA, tables=tables, inputs=inputs)
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(template_text(payload), encoding="utf-8", newline="\n")


def template_text(payload):
    """Valid JSON with one table row per line, so Git diffs of template changes stay readable."""
    dump = lambda value: json.dumps(value, ensure_ascii=False, separators=(",", ":"))
    lines = ['{"sha256":' + dump(digest(payload)) + ',"payload":{"format":' + dump(payload["format"]) +
             ',"schema":' + dump(payload["schema"]) + ',"inputs":' + dump(payload["inputs"]) + ',"tables":{']
    for t, name in enumerate(payload["tables"]):
        table = payload["tables"][name]
        lines.append(dump(name) + ':{"columns":' + dump(table["columns"]) + ',"rows":[')
        rows = table["rows"]
        lines += [dump(list(row)) + ("," if i + 1 < len(rows) else "") for i, row in enumerate(rows)]
        lines.append("]}" + ("," if t + 1 < len(payload["tables"]) else ""))
    lines.append("}}}")
    return "\n".join(lines) + "\n"


def template_data(path):
    bundle = json.loads(path.read_text(encoding="utf-8"))
    data = bundle["payload"]
    if digest(data) != bundle["sha256"] or data["format"] != 1 or data["schema"] != SCHEMA:
        raise ValueError("Unsupported or damaged world template.")
    if set(data["tables"]) != set(TABLES) or set(data["inputs"]) - set(INPUTS):
        raise ValueError("Template contains unexpected tables/files; refusing personal or executable data.")
    return data


def load_template(path, db):
    data = template_data(path)
    for name in TABLES:
        table = data["tables"][name]
        expected = columns(db, name)
        if table["columns"] != expected:
            raise ValueError(f"Template schema mismatch in {name}.")
        marks = ",".join("?" for _ in expected)
        db.executemany(f'INSERT INTO "{name}" VALUES ({marks})', table["rows"])
    if INPUTS[0] not in data["inputs"] or not list(csv.DictReader(io.StringIO(data["inputs"][INPUTS[0]]))):
        raise ValueError("Template has no combat coefficients.")
    return data["inputs"]


def ensure_stopped():
    if os.name == "nt":
        running = subprocess.check_output(["powershell", "-NoProfile", "-Command",
            "Get-Process | Where-Object ProcessName -eq 'reko-serverd' | Select-Object -ExpandProperty Id"], text=True)
        if running.strip():
            raise ValueError("Stop RE-KO before database maintenance.")


def prepare(path, template, server, reset=False):
    """Stage all changes on a copy; publish only after schema/content/integrity checks."""
    path = path.resolve()
    path.parent.mkdir(parents=True, exist_ok=True)
    existed = path.exists()
    if (not existed or reset) and not template.is_file():
        raise ValueError(f"Fresh creation needs the world template: {template} (tracked in the repository; restore it with git).")
    if existed:
        status(path)  # Includes future-version and integrity guards even on explicit reset.
    handle, name = tempfile.mkstemp(prefix=".reko-update-", suffix=".db", dir=path.parent)
    os.close(handle)
    stage = Path(name)
    backup = None
    try:
        if existed and not reset:
            with connect(path, True) as source, closing(sqlite3.connect(stage)) as target:
                source.backup(target)
        subprocess.run([str(server), "--prepare-db", str(stage)], check=True, timeout=30)
        inputs = {}
        with connect(stage) as db:
            db.execute("PRAGMA foreign_keys=ON")
            with db:
                if not existed or reset:
                    inputs = load_template(template, db)
                migrate_content(db, template)
                issues = readiness(db)
                if issues:
                    raise ValueError("World data incomplete: " + "; ".join(issues))
                verify(db)
            db.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        missing_inputs = [name for name in INPUTS if not (ROOT / "logs" / name).exists()]
        if missing_inputs and template.is_file():
            available = template_data(template)["inputs"]
            inputs.update({name: available[name] for name in missing_inputs if name in available})
        if INPUTS[0] in missing_inputs and INPUTS[0] not in inputs:
            raise ValueError("Combat coefficients are missing; provide the world template or reference CSV before startup.")
        # Closing/checkpointing the source prevents stale WAL replay after replacement.
        if existed:
            stamp = datetime.now().strftime("%Y%m%d-%H%M%S-%f")
            backup = path.parent / "logs" / f"before-database-update-{stamp}.db"
            backup.parent.mkdir(parents=True, exist_ok=True)
            with connect(path) as source, closing(sqlite3.connect(backup)) as target:
                source.backup(target)
                if source.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone()[0]:
                    raise ValueError("Database WAL is busy; another reader/writer must close before maintenance.")
        for relative, content in inputs.items():
            dest = ROOT / "logs" / relative
            if dest.exists() and dest.read_text(encoding="utf-8-sig") != content:
                raise ValueError(f"Existing {dest.name} differs from template; review it before creating this world.")
        for relative, content in inputs.items():
            dest = ROOT / "logs" / relative
            dest.parent.mkdir(parents=True, exist_ok=True)
            if not dest.exists():
                dest.write_text(content, encoding="utf-8")
        os.replace(stage, path)
        return backup
    finally:
        for candidate in (stage, Path(str(stage) + "-wal"), Path(str(stage) + "-shm")):
            candidate.unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("check", "update", "export-template", "reset"))
    parser.add_argument("--db", type=Path, default=ROOT / "reko.db")
    parser.add_argument("--template", type=Path, default=ROOT / "data/world-template.json")
    parser.add_argument("--replace", action="store_true", help="For export-template only: overwrite the template file.")
    parser.add_argument("--server", type=Path, default=ROOT / "target/debug/reko-serverd.exe")
    parser.add_argument("--confirm-reset", help="For reset only: exact database filename; all players will be removed.")
    args = parser.parse_args()
    if args.command == "check":
        issues = status(args.db)
        print("\n".join(issues) if issues else "Database schema/content are current.")
        return 2 if issues else 0
    if args.command == "export-template":
        export_template(args.db, args.template, args.replace)
        print("World-only template exported (no accounts or characters):", args.template)
        return 0
    ensure_stopped()
    reset = args.command == "reset"
    if reset and args.confirm_reset != args.db.name:
        raise ValueError("Reset requires --confirm-reset with the exact database filename. It removes all accounts/characters/clans.")
    if not reset and args.db.exists() and not status(args.db):
        print("Database schema/content are current; no changes.")
        return 0
    backup = prepare(args.db, args.template, args.server.resolve(), reset)
    print("Database ready. Previous save backup:", backup or "new save")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (ValueError, sqlite3.Error, OSError, subprocess.SubprocessError) as error:
        raise SystemExit(str(error)) from error
