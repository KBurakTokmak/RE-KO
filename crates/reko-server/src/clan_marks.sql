CREATE TABLE IF NOT EXISTS clan_marks (
 clan_id INTEGER PRIMARY KEY REFERENCES clans(id) ON DELETE CASCADE,
 version INTEGER NOT NULL CHECK(version BETWEEN 1 AND 32767),
 image BLOB NOT NULL CHECK(length(image) BETWEEN 1 AND 2400)
);
CREATE TABLE IF NOT EXISTS clan_mark_versions (
 clan_id INTEGER PRIMARY KEY CHECK(clan_id BETWEEN 1 AND 30000),
 version INTEGER NOT NULL CHECK(version BETWEEN 1 AND 32767)
);
INSERT OR IGNORE INTO clan_mark_versions(clan_id,version)
 SELECT clan_id,version FROM clan_marks;
