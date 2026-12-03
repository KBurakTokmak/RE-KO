//! Persistent account bans issued by operators (`op ban`/`op unban`/`op bans`).
//!
//! Known 1453 server behavior marks a banned account with authority 255; the
//! login server then answers `LS_LOGIN` with result 4 (`AUTH_BANNED`) and the
//! game server disconnects a banned account at character selection. RE-KO keeps
//! the ban per account with an optional expiry instead of an authority column.
use rusqlite::{Connection, OptionalExtension, params};

/// `LS_LOGIN (0xF3)` result for a banned account (1453 `AUTH_BANNED`).
pub(crate) const LOGIN_BANNED: u8 = 4;
/// Longest stored ban reason, in bytes.
pub(crate) const MAX_REASON: usize = 100;

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS account_bans (
        account TEXT NOT NULL PRIMARY KEY COLLATE NOCASE REFERENCES lobby_accounts(name),
        banned_at INTEGER NOT NULL,
        until INTEGER,
        reason TEXT NOT NULL DEFAULT '',
        banned_by TEXT NOT NULL DEFAULT '');",
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ban {
    pub account: String,
    /// Unix seconds; `None` is permanent.
    pub until: Option<i64>,
    pub reason: String,
    pub banned_by: String,
}

pub(crate) fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// The account's ban if it is still in force at `now`.
pub(crate) fn active(db: &Connection, account: &str, now: i64) -> rusqlite::Result<Option<Ban>> {
    db.query_row(
        "SELECT account,until,reason,banned_by FROM account_bans
        WHERE account=?1 AND (until IS NULL OR until>?2)",
        params![account, now],
        row,
    )
    .optional()
}

pub(crate) fn is_banned(db: &Connection, account: &str) -> bool {
    active(db, account, now())
        .unwrap_or_else(|error| {
            // Fail closed: an unreadable ban table must not let a banned account in.
            tracing::error!(%error, %account, "account ban lookup failed");
            Some(Ban {
                account: account.into(),
                until: None,
                reason: String::new(),
                banned_by: String::new(),
            })
        })
        .is_some()
}

/// Bans or re-bans an existing account, replacing any earlier ban.
pub(crate) fn ban(
    db: &Connection,
    account: &str,
    until: Option<i64>,
    reason: &str,
    banned_by: &str,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO account_bans(account,banned_at,until,reason,banned_by)
        VALUES ((SELECT name FROM lobby_accounts WHERE name=?1),?2,?3,?4,?5)
        ON CONFLICT(account) DO UPDATE SET banned_at=excluded.banned_at,
        until=excluded.until, reason=excluded.reason, banned_by=excluded.banned_by",
        params![account, now(), until, reason, banned_by],
    )?;
    Ok(())
}

/// Removes an active ban; expired rows are dropped silently and report `false`.
pub(crate) fn unban(db: &Connection, account: &str) -> rusqlite::Result<bool> {
    let was_active = active(db, account, now())?.is_some();
    db.execute("DELETE FROM account_bans WHERE account=?1", [account])?;
    Ok(was_active)
}

/// Active bans ordered by account; expired rows are removed.
pub(crate) fn list(db: &Connection, now: i64) -> rusqlite::Result<Vec<Ban>> {
    db.execute(
        "DELETE FROM account_bans WHERE until IS NOT NULL AND until<=?1",
        [now],
    )?;
    let mut statement = db.prepare(
        "SELECT account,until,reason,banned_by FROM account_bans ORDER BY account COLLATE NOCASE",
    )?;
    statement.query_map([], row)?.collect()
}

/// Canonical account name of `account`, if it exists.
pub(crate) fn account(db: &Connection, account: &str) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT name FROM lobby_accounts WHERE name=?1",
        [account],
        |r| r.get(0),
    )
    .optional()
}

/// Account owning the character `name`, online or offline.
pub(crate) fn character_account(db: &Connection, name: &str) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT account FROM lobby_characters WHERE name=?1",
        [name],
        |r| r.get(0),
    )
    .optional()
}

/// Whether any character of the account holds administrator privilege.
pub(crate) fn has_admin(db: &Connection, account: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM character_privileges p
        JOIN lobby_characters c ON c.account=p.account AND c.slot=p.slot
        WHERE p.account=?1 AND p.is_admin=1)",
        [account],
        |r| r.get(0),
    )
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Ban> {
    Ok(Ban {
        account: r.get(0)?,
        until: r.get(1)?,
        reason: r.get(2)?,
        banned_by: r.get(3)?,
    })
}

/// Parses `30m`, `12h`, `7d` (or `perm`) into seconds; `Some(None)` is permanent.
pub(crate) fn duration(text: &str) -> Option<Option<i64>> {
    if text.eq_ignore_ascii_case("perm") {
        return Some(None);
    }
    let scale = match text.as_bytes().last()?.to_ascii_lowercase() {
        b'm' => 60,
        b'h' => 3_600,
        b'd' => 86_400,
        _ => return None,
    };
    // The unit is ASCII, so this slice ends on a character boundary.
    let number = &text[..text.len() - 1];
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let seconds = number.parse::<i64>().ok()?.checked_mul(scale)?;
    (1..=MAX_SECONDS)
        .contains(&seconds)
        .then_some(Some(seconds))
}

/// Longest timed ban: ten years.
const MAX_SECONDS: i64 = 3_650 * 86_400;

/// Short remaining-time label for listings and replies.
pub(crate) fn remaining(until: Option<i64>, now: i64) -> String {
    let Some(until) = until else {
        return "permanent".into();
    };
    let minutes = ((until - now).max(0) + 59) / 60;
    if minutes >= 2 * 1440 {
        format!("{}d left", minutes / 1440)
    } else if minutes >= 120 {
        format!("{}h left", minutes / 60)
    } else {
        format!("{minutes}m left")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        crate::database::initialize(&db).unwrap();
        for account in ["Target", "other"] {
            crate::characters::ensure_account(&db, account).unwrap();
        }
        db
    }

    #[test]
    fn bans_persist_expire_replace_and_lift() {
        let db = db();
        assert!(!is_banned(&db, "target"));
        ban(&db, "TARGET", None, "botting", "Gm").unwrap();
        assert!(is_banned(&db, "target"));
        let ban_row = active(&db, "target", now()).unwrap().unwrap();
        assert_eq!(ban_row.account, "Target");
        assert_eq!(ban_row.reason, "botting");
        // Re-banning replaces the earlier ban instead of failing.
        ban(&db, "target", Some(now() - 1), "", "Gm").unwrap();
        assert!(!is_banned(&db, "target"));
        assert!(!unban(&db, "target").unwrap());
        ban(&db, "target", Some(now() + 60), "", "Gm").unwrap();
        ban(&db, "other", Some(now() - 5), "", "Gm").unwrap();
        let listed = list(&db, now()).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].account, "Target");
        assert_eq!(
            db.query_row("SELECT count(*) FROM account_bans", [], |r| r
                .get::<_, u32>(0))
                .unwrap(),
            1
        );
        assert!(unban(&db, "TARGET").unwrap());
        assert!(!unban(&db, "target").unwrap());
        assert!(!is_banned(&db, "target"));
        // Unknown accounts cannot be banned (NOT NULL on the account lookup).
        assert!(ban(&db, "ghost", None, "", "Gm").is_err());
    }

    #[test]
    fn durations_need_a_unit_and_stay_bounded() {
        assert_eq!(duration("30m"), Some(Some(1_800)));
        assert_eq!(duration("12H"), Some(Some(43_200)));
        assert_eq!(duration("7d"), Some(Some(604_800)));
        assert_eq!(duration("perm"), Some(None));
        assert_eq!(duration("3650d"), Some(Some(MAX_SECONDS)));
        for bad in [
            "",
            "m",
            "30",
            "0m",
            "-5m",
            "+5m",
            "3651d",
            "5w",
            "x5m",
            "5éd",
            "é",
            "99999999999999999999d",
        ] {
            assert_eq!(duration(bad), None, "{bad}");
        }
        assert_eq!(remaining(None, 0), "permanent");
        assert_eq!(remaining(Some(90), 0), "2m left");
        assert_eq!(remaining(Some(3 * 3_600), 0), "3h left");
        assert_eq!(remaining(Some(5 * 86_400), 0), "5d left");
    }
}
