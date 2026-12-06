//! Item sealing (`WIZ_ITEM_UPGRADE` 0x5B, subtype `ITEM_SEAL` 8).
//!
//! Known 1453 server behavior: sealing sets the item flag byte to 4 for a fee of
//! 1,000,000 Noah and the seal password of the account; unsealing clears the flag
//! with the same password; sealed items cannot be traded, mailed, sold to an NPC or
//! to a stall, upgraded, destroyed or dropped. The 1453 server compares the typed
//! code against a pre-set account seal password that RE-KO has no way to enter, so
//! the owner-approved rule is used instead: the first successful seal of an account
//! stores its password (Argon2id, like account passwords) and every later seal and
//! unseal must give the same one. Krowaz binding (type 3) has no 1453 client data
//! to bind and is answered "Seal Failed".
use crate::{lobby::Lobby, starter, world_entry::Session};
use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString, rand_core::OsRng},
};
use rusqlite::{Connection, OptionalExtension, params};

pub(crate) const PRICE: u32 = 1_000_000;
/// Longest seal password. The 1453 server allows 8 bytes, but the native seal
/// field accepts longer input (the owner's 9-character answer reached the
/// server), so RE-KO accepts up to 20 rather than refusing what the client allows.
const MAX_PASSWORD: usize = 20;
const SEAL: u8 = 1;
const UNSEAL: u8 = 2;
const OK: u8 = 1;
const FAILED: u8 = 2;
const NEED_COINS: u8 = 3;
const INVALID_CODE: u8 = 4;
const TOO_SOON: u8 = 7;
/// Minimum time between seal requests of one session.
const COOLDOWN: std::time::Duration = std::time::Duration::from_secs(1);

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS account_seal_passwords (
        account TEXT PRIMARY KEY COLLATE NOCASE,
        password_hash TEXT NOT NULL);",
    )
}

/// Parsed `5B 08 type i16 item:u32 pos:u8 len:u16 password`.
struct Request {
    kind: u8,
    item: u32,
    pos: usize,
    password: Vec<u8>,
}

fn parse(p: &[u8]) -> Option<Request> {
    if p.len() < 3 || p[0] != 0x5b || p[1] != 8 {
        return None;
    }
    let kind = p[2];
    let body = p.get(3..)?;
    // Krowaz binding has a different tail; it is refused before the password is read.
    if kind != SEAL && kind != UNSEAL {
        return Some(Request {
            kind,
            item: 0,
            pos: 0,
            password: Vec::new(),
        });
    }
    let item = u32::from_le_bytes(body.get(2..6)?.try_into().ok()?);
    let pos = usize::from(*body.get(6)?);
    let len = usize::from(u16::from_le_bytes(body.get(7..9)?.try_into().ok()?));
    let password = body.get(9..)?;
    (password.len() == len).then(|| Request {
        kind,
        item,
        pos,
        password: password.to_vec(),
    })
}

fn reply(kind: u8, code: u8, item: u32, pos: usize) -> Vec<u8> {
    let mut packet = vec![0x5b, 8, kind, code];
    if code == OK || code == INVALID_CODE {
        packet.extend(item.to_le_bytes());
        packet.push(pos as u8);
    }
    packet
}

fn verify(hash: &str, password: &[u8]) -> bool {
    PasswordHash::new(hash)
        .map(|parsed| Argon2::default().verify_password(password, &parsed).is_ok())
        .unwrap_or(false)
}

fn hash(password: &[u8]) -> anyhow::Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Ok(Argon2::default()
        .hash_password(password, &salt)
        .map_err(|e| anyhow::anyhow!("seal password hash: {e}"))?
        .to_string())
}

/// What the cheap first pass found.
enum Prepared {
    Answer(u8),
    /// The request is valid so far; the stored hash (if any) must now be checked
    /// or created outside the database lock.
    Hash(Option<String>),
}

fn stored_hash(db: &Connection, account: &str) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT password_hash FROM account_seal_passwords WHERE account=?1",
        [account],
        |r| r.get(0),
    )
    .optional()
}

/// Cheap validation under the database lock; no hashing happens here.
fn prepare(
    db: &Connection,
    account: &str,
    slot: u8,
    request: &Request,
) -> anyhow::Result<Prepared> {
    if request.pos >= 28 {
        return Ok(Prepared::Answer(FAILED));
    }
    let bag = starter::inventory(db, account, slot)?;
    let item = bag[request.pos];
    let valid = item.id != 0 && item.id == request.item;
    let wanted = request.kind == SEAL && !item.sealed() || request.kind == UNSEAL && item.sealed();
    if !valid || !wanted {
        return Ok(Prepared::Answer(FAILED));
    }
    if request.password.is_empty() || request.password.len() > MAX_PASSWORD {
        return Ok(Prepared::Answer(INVALID_CODE));
    }
    if request.kind == SEAL && starter::coins(db, account, slot)? < PRICE {
        return Ok(Prepared::Answer(NEED_COINS));
    }
    let stored = stored_hash(db, account)?;
    // Unsealing needs an existing password; the first seal defines it.
    if stored.is_none() && request.kind == UNSEAL {
        return Ok(Prepared::Answer(INVALID_CODE));
    }
    Ok(Prepared::Hash(stored))
}

/// Re-checks everything in one transaction and writes the result. `seen` is the
/// stored hash read before hashing; `new_hash` defines the account password on
/// the first seal. Returns the reply code and the new wallet.
fn apply(
    db: &mut Connection,
    account: &str,
    slot: u8,
    request: &Request,
    seen: &Option<String>,
    new_hash: Option<String>,
) -> anyhow::Result<(u8, Option<u32>)> {
    let tx = db.transaction()?;
    let bag = starter::inventory(&tx, account, slot)?;
    let item = bag[request.pos];
    let valid = item.id != 0 && item.id == request.item;
    let wanted = request.kind == SEAL && !item.sealed() || request.kind == UNSEAL && item.sealed();
    if !valid || !wanted || stored_hash(&tx, account)? != *seen {
        return Ok((FAILED, None));
    }
    let coins = starter::coins(&tx, account, slot)?;
    if request.kind == SEAL && coins < PRICE {
        return Ok((NEED_COINS, None));
    }
    if let Some(hash) = new_hash {
        tx.execute(
            "INSERT INTO account_seal_passwords VALUES (?1,?2)",
            params![account, hash],
        )?;
    }
    let flag = if request.kind == SEAL {
        starter::FLAG_SEALED
    } else {
        0
    };
    anyhow::ensure!(
        tx.execute(
            "UPDATE character_inventory SET flag=?5 WHERE account=?1 AND slot=?2 AND inventory_slot=?3 AND item_id=?4",
            params![account, slot, request.pos, request.item, flag],
        )? == 1,
        "item row missing"
    );
    let mut wallet = None;
    if request.kind == SEAL {
        let left = coins - PRICE;
        anyhow::ensure!(
            tx.execute(
                "UPDATE character_wallets SET coins=?3 WHERE account=?1 AND slot=?2",
                params![account, slot, left]
            )? == 1,
            "wallet missing"
        );
        wallet = Some(left);
    }
    tx.commit()?;
    Ok((OK, wallet))
}

/// Runs one request: validate and read the hash under the lock, hash or verify
/// on a blocking thread holding a login slot, then re-check and write.
async fn run(
    lobby: &Lobby,
    account: &str,
    slot: u8,
    request: &Request,
) -> anyhow::Result<(u8, Option<u32>)> {
    let prepared = prepare(&lobby.db.lock().unwrap(), account, slot, request)?;
    let seen = match prepared {
        Prepared::Answer(code) => return Ok((code, None)),
        Prepared::Hash(seen) => seen,
    };
    let permit = crate::auth::login_slot(lobby)
        .await
        .ok_or_else(|| anyhow::anyhow!("no hashing slot available"))?;
    let password = request.password.clone();
    let existing = seen.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        match existing {
            Some(stored) => verify(&stored, &password).then_some(None).ok_or(()),
            None => hash(&password).map(Some).map_err(|_| ()),
        }
    })
    .await?;
    let new_hash = match outcome {
        Ok(new_hash) => new_hash,
        Err(()) if seen.is_some() => return Ok((INVALID_CODE, None)),
        Err(()) => anyhow::bail!("seal password hash failed"),
    };
    apply(
        &mut lobby.db.lock().unwrap(),
        account,
        slot,
        request,
        &seen,
        new_hash,
    )
}

/// Handles one native seal request and returns the packets to send.
pub(crate) async fn process(
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
    p: &[u8],
) -> Vec<Vec<u8>> {
    let Some(request) = parse(p) else {
        return vec![vec![0x5b, 8, p.get(2).copied().unwrap_or(SEAL), FAILED]];
    };
    if !s.entered || s.skills.hp == 0 || !matches!(request.kind, SEAL | UNSEAL) {
        return vec![reply(request.kind, FAILED, 0, 0)];
    }
    // Known 1453 behavior: requests closer together than the cooldown are refused.
    let now = std::time::Instant::now();
    if s.seal_last
        .is_some_and(|last| now.duration_since(last) < COOLDOWN)
    {
        return vec![reply(request.kind, TOO_SOON, 0, 0)];
    }
    s.seal_last = Some(now);
    // Known 1453 behavior: no sealing while trading or running a selling stall.
    let busy = {
        let hub = lobby.social.lock().unwrap();
        crate::trade::busy(&hub, s.player_id) || hub.stalls.contains_key(&s.player_id)
    };
    if busy {
        return vec![reply(request.kind, FAILED, 0, 0)];
    }
    let result = run(lobby, account, s.character.slot, &request).await;
    let (code, wallet) = match result {
        Ok(outcome) => outcome,
        Err(error) => {
            tracing::warn!(account, %error, "item seal refused");
            (FAILED, None)
        }
    };
    let mut packets = vec![reply(request.kind, code, request.item, request.pos)];
    if code == OK {
        s.inventory[request.pos].flag = if request.kind == SEAL {
            starter::FLAG_SEALED
        } else {
            0
        };
        if let Some(left) = wallet {
            packets.push(crate::wallet::change(s.coins, left));
            s.coins = left;
        }
        tracing::info!(account, name=%s.character.name, item=request.item, pos=request.pos, kind=request.kind, "item seal committed");
    }
    packets
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(kind: u8, item: u32, pos: u8, password: &str) -> Vec<u8> {
        let mut p = vec![0x5b, 8, kind];
        p.extend((-1i16).to_le_bytes());
        p.extend(item.to_le_bytes());
        p.push(pos);
        p.extend((password.len() as u16).to_le_bytes());
        p.extend(password.as_bytes());
        p
    }

    fn give(lobby: &Lobby, s: &mut Session, pos: usize, id: u32) {
        lobby.db.lock().unwrap().execute(
            "INSERT OR REPLACE INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES ('test',0,?1,?2,100,1)",
            params![pos, id],
        ).unwrap();
        s.inventory[pos] = starter::Item {
            id,
            durability: 100,
            count: 1,
            flag: 0,
        };
    }

    /// Runs one request with the cooldown already elapsed.
    async fn go(lobby: &Lobby, s: &mut Session, p: Vec<u8>) -> Vec<Vec<u8>> {
        s.seal_last = None;
        process(lobby, "test", s, &p).await
    }

    fn saved_flag(lobby: &Lobby, pos: usize) -> u8 {
        starter::inventory(&lobby.db.lock().unwrap(), "test", 0).unwrap()[pos].flag
    }

    fn coins(lobby: &Lobby) -> u32 {
        starter::coins(&lobby.db.lock().unwrap(), "test", 0).unwrap()
    }

    fn set_coins(lobby: &Lobby, s: &mut Session, coins: u32) {
        lobby
            .db
            .lock()
            .unwrap()
            .execute("UPDATE character_wallets SET coins=?1", [coins])
            .unwrap();
        s.coins = coins;
    }

    #[tokio::test]
    async fn seal_and_unseal_follow_account_password_price_and_replay_rules() {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        give(&lobby, &mut s, 2, 110110001);
        give(&lobby, &mut s, 3, 120150001);
        set_coins(&lobby, &mut s, 1_000_000);
        // Bad slot, wrong item id and bad passwords change nothing.
        assert_eq!(
            go(&lobby, &mut s, request(1, 110110001, 9, "comolok")).await[0],
            vec![0x5b, 8, 1, FAILED]
        );
        assert_eq!(
            go(&lobby, &mut s, request(1, 120150001, 2, "x")).await[0],
            vec![0x5b, 8, 1, FAILED]
        );
        assert_eq!(
            go(&lobby, &mut s, request(1, 110110001, 2, "")).await[0][3],
            INVALID_CODE
        );
        assert_eq!(
            go(
                &lobby,
                &mut s,
                request(1, 110110001, 2, "123456789012345678901")
            )
            .await[0][3],
            INVALID_CODE
        );
        assert_eq!((saved_flag(&lobby, 2), coins(&lobby)), (0, 1_000_000));
        // Insufficient Noah.
        set_coins(&lobby, &mut s, 999_999);
        assert_eq!(
            go(&lobby, &mut s, request(1, 110110001, 2, "comolok")).await[0],
            vec![0x5b, 8, 1, NEED_COINS]
        );
        assert_eq!(saved_flag(&lobby, 2), 0);
        set_coins(&lobby, &mut s, 1_500_000);
        // The first seal defines the account password and charges once.
        let reply = go(&lobby, &mut s, request(1, 110110001, 2, "comolok")).await;
        let mut expected = vec![0x5b, 8, 1, OK];
        expected.extend(110110001u32.to_le_bytes());
        expected.push(2);
        assert_eq!(reply[0], expected);
        assert_eq!(reply[1][0], 0x4a);
        assert_eq!(
            (saved_flag(&lobby, 2), coins(&lobby), s.coins),
            (4, 500_000, 500_000)
        );
        assert!(s.inventory[2].sealed());
        // A replay of the same request is refused and does not charge again.
        assert_eq!(
            go(&lobby, &mut s, request(1, 110110001, 2, "comolok")).await[0][3],
            FAILED
        );
        assert_eq!(coins(&lobby), 500_000);
        // Another item needs the same password.
        set_coins(&lobby, &mut s, 2_000_000);
        assert_eq!(
            go(&lobby, &mut s, request(1, 120150001, 3, "other")).await[0][3],
            INVALID_CODE
        );
        assert_eq!((saved_flag(&lobby, 3), coins(&lobby)), (0, 2_000_000));
        assert_eq!(
            go(&lobby, &mut s, request(1, 120150001, 3, "comolok")).await[0][3],
            OK
        );
        // Unsealing needs the password, only works on sealed items and is free.
        assert_eq!(
            go(&lobby, &mut s, request(2, 110110001, 2, "other")).await[0][3],
            INVALID_CODE
        );
        assert_eq!(saved_flag(&lobby, 2), 4);
        assert_eq!(
            go(&lobby, &mut s, request(2, 110110001, 2, "comolok")).await[0][3],
            OK
        );
        assert_eq!((saved_flag(&lobby, 2), coins(&lobby)), (0, 1_000_000));
        assert!(!s.inventory[2].sealed());
        assert_eq!(
            go(&lobby, &mut s, request(2, 110110001, 2, "comolok")).await[0][3],
            FAILED
        );
        // Krowaz binding is not supported and a truncated request is refused.
        assert_eq!(
            go(&lobby, &mut s, vec![0x5b, 8, 3, 0, 0, 1, 2, 3, 4, 0, 0, 0]).await[0],
            vec![0x5b, 8, 3, FAILED]
        );
        assert_eq!(
            go(&lobby, &mut s, vec![0x5b, 8, 1, 0xff]).await[0][3],
            FAILED
        );
    }

    #[tokio::test]
    async fn the_flag_survives_equipment_moves_and_reaches_every_item_record() {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        give(&lobby, &mut s, 2, 110110001);
        assert_eq!(
            go(&lobby, &mut s, request(1, 110110001, 2, "pw")).await[0][3],
            OK
        );
        let flagged = |bag: &[starter::Item; 28]| bag[2].flag;
        // Equip (bag -> weapon slot 6) and unequip again through the native move.
        let mut mv = vec![0x1f, 1];
        mv.extend(110110001u32.to_le_bytes());
        mv.extend([2, 6]);
        assert_eq!(
            crate::inventory::handle(&lobby, Some("test"), Some(&mut s), &mv)[..2],
            [0x1f, 1]
        );
        assert_eq!(s.equipment[6].flag, 4);
        assert_eq!(
            starter::equipment(&lobby.db.lock().unwrap(), "test", 0).unwrap()[6].flag,
            4
        );
        let mut back = vec![0x1f, 2];
        back.extend(110110001u32.to_le_bytes());
        back.extend([6, 5]);
        assert_eq!(
            crate::inventory::handle(&lobby, Some("test"), Some(&mut s), &back)[..2],
            [0x1f, 1]
        );
        assert_eq!(s.inventory[5].flag, 4);
        assert_eq!(
            flagged(&starter::inventory(&lobby.db.lock().unwrap(), "test", 0).unwrap()),
            0
        );
        assert_eq!(
            starter::inventory(&lobby.db.lock().unwrap(), "test", 0).unwrap()[5].flag,
            4
        );
    }

    #[tokio::test]
    async fn requests_are_throttled_refused_while_busy_and_recheck_the_stored_hash() {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        give(&lobby, &mut s, 2, 110110001);
        set_coins(&lobby, &mut s, 5_000_000);
        // A wrong password right after another request answers "too soon".
        let wrong = request(2, 110110001, 2, "bad");
        assert_eq!(go(&lobby, &mut s, wrong.clone()).await[0][3], FAILED);
        assert_eq!(
            process(&lobby, "test", &mut s, &wrong).await[0],
            vec![0x5b, 8, 2, TOO_SOON]
        );
        s.seal_last = Some(std::time::Instant::now() - COOLDOWN);
        assert_eq!(process(&lobby, "test", &mut s, &wrong).await[0][3], FAILED);
        // Trading or a stall refuses sealing without charging.
        {
            let mut hub = lobby.social.lock().unwrap();
            crate::trade::start_for_test(&mut hub, s.player_id, s.player_id.wrapping_add(1));
        }
        let seal = request(1, 110110001, 2, "pw");
        assert_eq!(go(&lobby, &mut s, seal.clone()).await[0][3], FAILED);
        {
            let mut hub = lobby.social.lock().unwrap();
            hub.exchanges.clear();
            crate::merchant::open_for_test(&mut hub, s.player_id, s.position);
        }
        assert_eq!(
            (
                go(&lobby, &mut s, seal.clone()).await[0][3],
                saved_flag(&lobby, 2)
            ),
            (FAILED, 0)
        );
        assert_eq!(coins(&lobby), 5_000_000);
        lobby.social.lock().unwrap().stalls.clear();
        assert_eq!(go(&lobby, &mut s, seal.clone()).await[0][3], OK);
        // The write is refused if the stored hash changed while hashing.
        let unseal = Request {
            kind: UNSEAL,
            item: 110110001,
            pos: 2,
            password: b"pw".to_vec(),
        };
        let mut db = lobby.db.lock().unwrap();
        let stale = apply(&mut db, "test", 0, &unseal, &None, None).unwrap();
        assert_eq!(stale.0, FAILED);
        let seen = stored_hash(&db, "test").unwrap();
        assert!(seen.is_some());
        assert_eq!(
            apply(&mut db, "test", 0, &unseal, &seen, None).unwrap().0,
            OK
        );
    }
}
