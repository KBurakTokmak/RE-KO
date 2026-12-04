CREATE TABLE IF NOT EXISTS character_letters (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account TEXT NOT NULL COLLATE NOCASE,
    slot INTEGER NOT NULL,
    sender TEXT NOT NULL,
    sender_account TEXT COLLATE NOCASE,
    sender_slot INTEGER,
    subject BLOB NOT NULL,
    body BLOB NOT NULL,
    item_id INTEGER NOT NULL DEFAULT 0,
    item_count INTEGER NOT NULL DEFAULT 0,
    item_durability INTEGER NOT NULL DEFAULT 0,
    coins INTEGER NOT NULL DEFAULT 0,
    status INTEGER NOT NULL DEFAULT 1 CHECK(status IN (1,2)),
    claimed INTEGER NOT NULL DEFAULT 0 CHECK(claimed IN (0,1)),
    returned INTEGER NOT NULL DEFAULT 0 CHECK(returned IN (0,1)),
    sent_at INTEGER NOT NULL,
    read_at INTEGER,
    FOREIGN KEY(account,slot) REFERENCES lobby_characters(account,slot) ON DELETE CASCADE);
CREATE INDEX IF NOT EXISTS character_letters_box ON character_letters(account,slot,status,id);
CREATE INDEX IF NOT EXISTS character_letters_sender ON character_letters(sender_account,sender_slot)
