//! Which characters are logged in right now, readable by offline tools.
//!
//! A row is written when a connection selects a character (its items, Noah and
//! progress are loaded into the live session from that moment), removed when the
//! connection ends, and the whole table is cleared at server start (a crash may
//! leave rows behind). The external admin tool refuses edits for these characters
//! because the live session would overwrite them.
use rusqlite::{Connection, params};

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(include_str!("online.sql"))
}

/// Marks the account's selected character as in the world (one per account).
pub(crate) fn enter(db: &Connection, account: &str, slot: u8) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO online_characters(account,slot,since) VALUES (?1,?2,?3)
         ON CONFLICT(account) DO UPDATE SET slot=excluded.slot,since=excluded.since",
        params![account, slot, chrono::Utc::now().timestamp()],
    )?;
    Ok(())
}

/// Removes the account's online mark (connection closed).
pub(crate) fn leave(db: &Connection, account: &str) -> rusqlite::Result<()> {
    db.execute("DELETE FROM online_characters WHERE account=?1", [account])?;
    Ok(())
}

/// Forgets every mark; nobody is connected right after a start.
pub(crate) fn clear(db: &Connection) -> rusqlite::Result<()> {
    db.execute("DELETE FROM online_characters", [])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(db: &Connection) -> i64 {
        db.query_row("SELECT count(*) FROM online_characters", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn marks_are_per_account_replaced_on_reselect_and_cleared() {
        let db = Connection::open_in_memory().unwrap();
        crate::database::initialize(&db).unwrap();
        crate::database::initialize(&db).unwrap();
        enter(&db, "Alice", 0).unwrap();
        enter(&db, "alice", 2).unwrap();
        enter(&db, "bob", 1).unwrap();
        let slot: u8 = db
            .query_row(
                "SELECT slot FROM online_characters WHERE account='ALICE'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(slot, 2);
        leave(&db, "ALICE").unwrap();
        assert_eq!(count(&db), 1);
        clear(&db).unwrap();
        assert_eq!(count(&db), 0);
    }

    #[test]
    fn dropping_the_account_lease_clears_the_mark_even_after_a_failed_select() {
        let lobby = crate::social::tests::lobby();
        let ip: std::net::IpAddr = [127, 0, 0, 1].into();
        let count = || count(&lobby.db.lock().unwrap());
        let lease = lobby.lease_account(ip, "Mover").unwrap();
        enter(&lobby.db.lock().unwrap(), lease.name(), 0).unwrap();
        assert_eq!(count(), 1);
        // A panicking connection task still drops its lease.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _held = lease;
            panic!("task failed");
        }));
        assert!(result.is_err());
        assert_eq!(count(), 0);
        // A newer lease's mark is not removed by an older lease's drop.
        let first = lobby.lease_account(ip, "mover").unwrap();
        drop(first);
        let second = lobby.lease_account(ip, "mover").unwrap();
        enter(&lobby.db.lock().unwrap(), second.name(), 1).unwrap();
        assert_eq!(count(), 1);
        drop(second);
        assert_eq!(count(), 0);
    }
}
