CREATE TABLE IF NOT EXISTS clan_funds (
 clan_id INTEGER PRIMARY KEY REFERENCES clans(id) ON DELETE CASCADE,
 balance INTEGER NOT NULL DEFAULT 0 CHECK(balance>=0),
 auto_contribution INTEGER NOT NULL DEFAULT 1 CHECK(auto_contribution IN (0,1))
);
CREATE TABLE IF NOT EXISTS clan_donations (
 account TEXT NOT NULL COLLATE NOCASE, slot INTEGER NOT NULL,
 clan_id INTEGER NOT NULL REFERENCES clans(id) ON DELETE CASCADE,
 donated INTEGER NOT NULL CHECK(donated>0),
 PRIMARY KEY(account,slot),
 FOREIGN KEY(account,slot) REFERENCES lobby_characters(account,slot) ON DELETE CASCADE
);
