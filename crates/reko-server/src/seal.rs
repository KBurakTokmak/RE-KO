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

/// Runs one request against the save. Returns the reply code and the new wallet.
fn apply(
    db: &mut Connection,
    account: &str,
    slot: u8,
    request: &Request,
) -> anyhow::Result<(u8, Option<u32>)> {
    if request.pos >= 28 {
        return Ok((FAILED, None));
    }
    let tx = db.transaction()?;
    let bag = starter::inventory(&tx, account, slot)?;
    let item = bag[request.pos];
    let valid = item.id != 0 && item.id == request.item;
    let wanted = request.kind == SEAL && !item.sealed() || request.kind == UNSEAL && item.sealed();
    if !valid || !wanted {
        return Ok((FAILED, None));
    }
    if request.password.is_empty() || request.password.len() > MAX_PASSWORD {
        return Ok((INVALID_CODE, None));
    }
    let coins = starter::coins(&tx, account, slot)?;
    if request.kind == SEAL && coins < PRICE {
        return Ok((NEED_COINS, None));
    }
    let stored: Option<String> = tx
        .query_row(
            "SELECT password_hash FROM account_seal_passwords WHERE account=?1",
            [account],
            |r| r.get(0),
        )
        .optional()?;
    match stored {
        Some(hash) => {
            if !verify(&hash, &request.password) {
                return Ok((INVALID_CODE, None));
            }
        }
        // Unsealing needs an existing password; the first seal defines it.
        None if request.kind == UNSEAL => return Ok((INVALID_CODE, None)),
        None => {
            let salt = SaltString::generate(&mut OsRng);
            let hash = Argon2::default()
                .hash_password(&request.password, &salt)
                .map_err(|e| anyhow::anyhow!("seal password hash: {e}"))?
                .to_string();
            tx.execute(
                "INSERT INTO account_seal_passwords VALUES (?1,?2)",
                params![account, hash],
            )?;
        }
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

/// Handles one native seal request and returns the packets to send.
pub(crate) fn process(lobby: &Lobby, account: &str, s: &mut Session, p: &[u8]) -> Vec<Vec<u8>> {
    let Some(request) = parse(p) else {
        return vec![vec![0x5b, 8, p.get(2).copied().unwrap_or(SEAL), FAILED]];
    };
    if !s.entered || s.skills.hp == 0 || !matches!(request.kind, SEAL | UNSEAL) {
        return vec![reply(request.kind, FAILED, 0, 0)];
    }
    let result = apply(
        &mut lobby.db.lock().unwrap(),
        account,
        s.character.slot,
        &request,
    );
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

    #[test]
    fn seal_and_unseal_follow_account_password_price_and_replay_rules() {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        give(&lobby, &mut s, 2, 110110001);
        give(&lobby, &mut s, 3, 120150001);
        set_coins(&lobby, &mut s, 1_000_000);
        let go = |s: &mut Session, p: Vec<u8>| process(&lobby, "test", s, &p);
        // Bad slot, wrong item id and bad passwords change nothing.
        assert_eq!(
            go(&mut s, request(1, 110110001, 9, "comolok"))[0],
            vec![0x5b, 8, 1, FAILED]
        );
        assert_eq!(
            go(&mut s, request(1, 120150001, 2, "x"))[0],
            vec![0x5b, 8, 1, FAILED]
        );
        assert_eq!(go(&mut s, request(1, 110110001, 2, ""))[0][3], INVALID_CODE);
        assert_eq!(
            go(&mut s, request(1, 110110001, 2, "123456789012345678901"))[0][3],
            INVALID_CODE
        );
        assert_eq!((saved_flag(&lobby, 2), coins(&lobby)), (0, 1_000_000));
        // Insufficient Noah.
        set_coins(&lobby, &mut s, 999_999);
        assert_eq!(
            go(&mut s, request(1, 110110001, 2, "comolok"))[0],
            vec![0x5b, 8, 1, NEED_COINS]
        );
        assert_eq!(saved_flag(&lobby, 2), 0);
        set_coins(&lobby, &mut s, 1_500_000);
        // The first seal defines the account password and charges once.
        let reply = go(&mut s, request(1, 110110001, 2, "comolok"));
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
            go(&mut s, request(1, 110110001, 2, "comolok"))[0][3],
            FAILED
        );
        assert_eq!(coins(&lobby), 500_000);
        // Another item needs the same password.
        set_coins(&lobby, &mut s, 2_000_000);
        assert_eq!(
            go(&mut s, request(1, 120150001, 3, "other"))[0][3],
            INVALID_CODE
        );
        assert_eq!((saved_flag(&lobby, 3), coins(&lobby)), (0, 2_000_000));
        assert_eq!(go(&mut s, request(1, 120150001, 3, "comolok"))[0][3], OK);
        // Unsealing needs the password, only works on sealed items and is free.
        assert_eq!(
            go(&mut s, request(2, 110110001, 2, "other"))[0][3],
            INVALID_CODE
        );
        assert_eq!(saved_flag(&lobby, 2), 4);
        assert_eq!(go(&mut s, request(2, 110110001, 2, "comolok"))[0][3], OK);
        assert_eq!((saved_flag(&lobby, 2), coins(&lobby)), (0, 1_000_000));
        assert!(!s.inventory[2].sealed());
        assert_eq!(
            go(&mut s, request(2, 110110001, 2, "comolok"))[0][3],
            FAILED
        );
        // Krowaz binding is not supported and a truncated request is refused.
        assert_eq!(
            go(&mut s, vec![0x5b, 8, 3, 0, 0, 1, 2, 3, 4, 0, 0, 0])[0],
            vec![0x5b, 8, 3, FAILED]
        );
        assert_eq!(go(&mut s, vec![0x5b, 8, 1, 0xff])[0][3], FAILED);
    }

    #[test]
    fn the_flag_survives_equipment_moves_and_reaches_every_item_record() {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        give(&lobby, &mut s, 2, 110110001);
        assert_eq!(
            process(&lobby, "test", &mut s, &request(1, 110110001, 2, "pw"))[0][3],
            OK
        );
        let flagged = |bag: &[starter::Item; 28]| bag[2].flag;
        let packet = crate::inventory::count_packet(&[(2, s.inventory[2])]);
        assert_eq!(packet[3 + 6 + 4], 4, "bag refresh carries the flag");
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
}
