CREATE TABLE IF NOT EXISTS natural_bots (
    name TEXT PRIMARY KEY COLLATE NOCASE,
    nation INTEGER NOT NULL CHECK(nation IN (1,2)),
    race INTEGER NOT NULL,
    class INTEGER NOT NULL,
    job INTEGER NOT NULL CHECK(job BETWEEN 1 AND 4),
    spec TEXT NOT NULL DEFAULT '',
    face INTEGER NOT NULL,
    hair INTEGER NOT NULL,
    level INTEGER NOT NULL CHECK(level BETWEEN 1 AND 80),
    xp INTEGER NOT NULL DEFAULT 0,
    coins INTEGER NOT NULL DEFAULT 0 CHECK(coins >= 0),
    seed INTEGER NOT NULL DEFAULT 0,
    zone INTEGER NOT NULL,
    area TEXT NOT NULL DEFAULT '',
    x REAL NOT NULL,
    z REAL NOT NULL,
    online INTEGER NOT NULL DEFAULT 0,
    next_login INTEGER NOT NULL DEFAULT 0,
    session_end INTEGER NOT NULL DEFAULT 0,
    born INTEGER NOT NULL DEFAULT 0,
    play_day INTEGER NOT NULL DEFAULT 0,
    play_budget_ms INTEGER NOT NULL DEFAULT 0,
    played_ms INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT 0,
    spots TEXT NOT NULL DEFAULT '',
    stall_until INTEGER NOT NULL DEFAULT 0,
    stall_prices TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS natural_bot_items (
    name TEXT NOT NULL COLLATE NOCASE,
    place TEXT NOT NULL CHECK(place IN ('bag','equip')),
    slot INTEGER NOT NULL CHECK(slot BETWEEN 0 AND 27),
    item_id INTEGER NOT NULL,
    durability INTEGER NOT NULL,
    count INTEGER NOT NULL DEFAULT 1,
    flag INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(name, place, slot)
);
CREATE TABLE IF NOT EXISTS natural_bot_inn (
    name TEXT NOT NULL COLLATE NOCASE,
    slot INTEGER NOT NULL CHECK(slot BETWEEN 0 AND 191),
    item_id INTEGER NOT NULL,
    durability INTEGER NOT NULL,
    count INTEGER NOT NULL DEFAULT 1,
    flag INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(name, slot)
);
CREATE TABLE IF NOT EXISTS natural_bot_quests (
    name TEXT NOT NULL COLLATE NOCASE,
    quest INTEGER NOT NULL,
    state INTEGER NOT NULL CHECK(state IN (1,2,4)),
    c1 INTEGER NOT NULL DEFAULT 0,
    c2 INTEGER NOT NULL DEFAULT 0,
    c3 INTEGER NOT NULL DEFAULT 0,
    c4 INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(name, quest)
);
CREATE TABLE IF NOT EXISTS natural_bot_clans (
    name TEXT PRIMARY KEY COLLATE NOCASE,
    clan_id INTEGER NOT NULL,
    fame INTEGER NOT NULL CHECK(fame IN (1,2,4))
);
CREATE INDEX IF NOT EXISTS natural_clan_members ON natural_bot_clans(clan_id);
CREATE TABLE IF NOT EXISTS natural_bot_pals (
    a TEXT NOT NULL COLLATE NOCASE,
    b TEXT NOT NULL COLLATE NOCASE,
    seconds INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(a, b)
);
-- Where bots on a trip (Ardream, Ronark Land, Border Defence War) are now, in
-- metres. Their own row keeps the place they return to. Only shown, never read back.
CREATE TABLE IF NOT EXISTS natural_bot_away (
    name TEXT PRIMARY KEY COLLATE NOCASE,
    zone INTEGER NOT NULL,
    x REAL NOT NULL,
    z REAL NOT NULL
);
-- Events with a prize ('temple', 'bdw') natural bots took part in lately, so that others
-- get their turn (`hunt_temple.rs`, old rows are deleted).
CREATE TABLE IF NOT EXISTS natural_bot_events (
    name TEXT NOT NULL COLLATE NOCASE,
    event TEXT NOT NULL,
    at INTEGER NOT NULL
);
-- National points of natural bots (a bot without a row has the 300 of a new character).
CREATE TABLE IF NOT EXISTS natural_bot_points (
    name TEXT PRIMARY KEY COLLATE NOCASE,
    total INTEGER NOT NULL DEFAULT 300 CHECK(total>=0),
    monthly INTEGER NOT NULL DEFAULT 0 CHECK(monthly>=0),
    overall_rank INTEGER CHECK(overall_rank BETWEEN 1 AND 100),
    monthly_rank INTEGER CHECK(monthly_rank BETWEEN 1 AND 100),
    overall_claim INTEGER NOT NULL DEFAULT 0,
    monthly_claim INTEGER NOT NULL DEFAULT 0
)
