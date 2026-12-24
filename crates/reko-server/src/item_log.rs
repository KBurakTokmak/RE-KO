//! The latest anvil attempts and unique finds of players and bots, kept for
//! the admin tool's log page. A runtime table: nothing in the game reads it.
use rusqlite::{Connection, params};

/// Entries kept of each kind; older ones are dropped.
const KEPT: [(&str, i64); 2] = [(UPGRADE, 5_000), (UNIQUE, 2_000)];
const UPGRADE: &str = "upgrade";
const UNIQUE: &str = "unique";

/// One line of the log.
#[derive(Clone, Debug, Default)]
pub(crate) struct Entry {
    pub kind: &'static str,
    /// Unix time in seconds.
    pub at: i64,
    pub name: String,
    pub bot: bool,
    pub zone: u8,
    /// The item put on the anvil, or the unique found.
    pub item: u32,
    /// What the anvil made of it; 0 when it burned.
    pub result: u32,
    pub scroll: u32,
    pub cost: u32,
    /// Where the scroll or the unique came from.
    pub source: String,
}

impl Entry {
    pub(crate) fn upgrade(name: &str, item: u32, result: Option<u32>) -> Self {
        Self {
            result: result.unwrap_or(0),
            ..Self::new(UPGRADE, name, item)
        }
    }

    pub(crate) fn unique(name: &str, item: u32, source: &str) -> Self {
        Self {
            source: source.to_owned(),
            ..Self::new(UNIQUE, name, item)
        }
    }

    fn new(kind: &'static str, name: &str, item: u32) -> Self {
        Self {
            kind,
            at: i64::try_from(crate::skills::now_ms() / 1000).unwrap_or(0),
            name: name.to_owned(),
            item,
            ..Self::default()
        }
    }
}

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS item_log (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            at INTEGER NOT NULL,
            kind TEXT NOT NULL,
            name TEXT NOT NULL,
            bot INTEGER NOT NULL,
            zone INTEGER NOT NULL,
            item INTEGER NOT NULL,
            result INTEGER NOT NULL,
            scroll INTEGER NOT NULL,
            cost INTEGER NOT NULL,
            source TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS item_log_kind ON item_log(kind,id);",
    )
}

/// Adds the entries and drops the oldest beyond what is kept.
pub(crate) fn write(db: &Connection, entries: &[Entry]) -> rusqlite::Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let tx = db.unchecked_transaction()?;
    {
        let mut add = tx.prepare_cached(
            "INSERT INTO item_log(at,kind,name,bot,zone,item,result,scroll,cost,source)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        )?;
        for e in entries {
            add.execute(params![
                e.at, e.kind, e.name, e.bot, e.zone, e.item, e.result, e.scroll, e.cost, e.source
            ])?;
        }
    }
    for (kind, kept) in KEPT {
        tx.execute(
            "DELETE FROM item_log WHERE kind=?1 AND id<=
             (SELECT id FROM item_log WHERE kind=?1 ORDER BY id DESC LIMIT 1 OFFSET ?2)",
            params![kind, kept],
        )?;
    }
    tx.commit()
}

/// Records what a player did. A log that cannot be written never fails the
/// game action, which is committed already.
pub(crate) fn record(lobby: &crate::lobby::Lobby, entry: Entry) {
    if let Err(error) = write(&lobby.db.lock().unwrap(), &[entry]) {
        tracing::warn!(%error, "item log not written");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_keeps_the_latest_entries_of_each_kind() {
        let db = Connection::open_in_memory().unwrap();
        initialize(&db).unwrap();
        initialize(&db).unwrap();
        write(&db, &[Entry::unique("Finder", 7, "monster")]).unwrap();
        let burned: Vec<Entry> = (0..5_010)
            .map(|n| Entry::upgrade("Smith", n, (n % 2 == 0).then_some(n + 1)))
            .collect();
        write(&db, &burned).unwrap();
        let one = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(
            one("SELECT count(*) FROM item_log WHERE kind='upgrade'"),
            5_000
        );
        assert_eq!(
            one("SELECT min(item) FROM item_log WHERE kind='upgrade'"),
            10
        );
        assert_eq!(one("SELECT result FROM item_log WHERE item=5009"), 0);
        assert_eq!(one("SELECT result FROM item_log WHERE item=5008"), 5_009);
        // The many upgrades push no unique out.
        assert_eq!(one("SELECT count(*) FROM item_log WHERE kind='unique'"), 1);
    }
}
