//! Native `WIZ_LOGOSSHOUT (0x7D)`: the "Logos's Shout" server-wide message.
//!
//! Native client evidence: using an item whose first effect is 504002 or 504007
//! opens a text box (string 7691) that sends `[0x7D, 1, len:u8, text]` with
//! `len` 1..=80 and no terminator. The client's `0x7D` handler reads `[sub:u8]`:
//! sub 1 is a result `[1, code:u8]` (code 1 is followed by `number:u8` and shows
//! "registered as number %d"; 0xFD "try again later", 0xFE "no Logos's Shout
//! item", anything else "registration failed"); sub 2 is the banner
//! `[2, len:u8, text]` shown to everyone. Items 800075000 and 910143000 are the
//! only two item rows with those effects; they are charged items (kind 255,
//! durability is the number of uses, 10 and 5). Request sub 2 belongs to a
//! different item family and is not handled here.
use crate::{inventory, lobby::Lobby, operator_chat, starter, world_entry::Session};

/// Items whose first effect opens the Logos's Shout dialog in the native client.
pub(crate) const ITEMS: [u32; 2] = [800075000, 910143000];
const OPCODE: u8 = 0x7D;
const MAX_TEXT: usize = 0x50;
const REGISTERED: u8 = 1;
const NO_ITEM: u8 = 0xFE;
const FAILED: u8 = 0xFF;

fn result(code: u8) -> Vec<u8> {
    vec![OPCODE, 1, code]
}

fn parse(payload: &[u8]) -> Option<&[u8]> {
    let [OPCODE, 1, len, text @ ..] = payload else {
        return None;
    };
    let len = usize::from(*len);
    (len != 0
        && len <= MAX_TEXT
        && text.len() == len
        && text.iter().all(|b| *b >= 0x20 && *b != 0x7F))
    .then_some(text)
}

/// Handles one request; returns the packets for the requester's socket.
/// The banner reaches every online player (including the sender) via the hub.
pub(crate) fn process(
    lobby: &Lobby,
    account: &str,
    session: &mut Session,
    payload: &[u8],
) -> Vec<Vec<u8>> {
    let Some(text) = parse(payload) else {
        return Vec::new();
    };
    if !session.entered || session.zone_loading || session.skills.hp == 0 {
        return vec![result(FAILED)];
    }
    if operator_chat::is_muted(&mut lobby.social.lock().unwrap(), account) {
        return vec![
            result(FAILED),
            operator_chat::notice(b"Your chat is muted."),
        ];
    }
    let slot = session.character.slot;
    let changed = {
        let db = lobby.db.lock().unwrap();
        let Ok(tx) = db.unchecked_transaction() else {
            return vec![result(FAILED)];
        };
        let Ok(bag) = starter::inventory(&tx, account, slot) else {
            return vec![result(FAILED)];
        };
        let Some(id) = bag
            .iter()
            .find(|i| ITEMS.contains(&i.id) && i.count == 1 && i.durability > 0)
            .map(|i| i.id)
        else {
            return vec![result(NO_ITEM)];
        };
        let Ok(changed) = inventory::consume_charges(&tx, account, slot, id, 1) else {
            return vec![result(NO_ITEM)];
        };
        if tx.commit().is_err() {
            return vec![result(FAILED)];
        }
        if let Ok(bag) = starter::inventory(&db, account, slot) {
            session.inventory = bag;
        }
        changed
    };
    let mut banner = format!("{} : ", session.character.name).into_bytes();
    banner.extend_from_slice(text);
    let mut packet = vec![OPCODE, 2, banner.len() as u8];
    packet.extend_from_slice(&banner);
    {
        let mut hub = lobby.social.lock().unwrap();
        let ids: Vec<u16> = hub.players.keys().copied().collect();
        hub.send_many(&ids, &packet);
    }
    tracing::info!(player=%session.character.name, text=%String::from_utf8_lossy(text), "logos shout");
    vec![
        vec![OPCODE, 1, REGISTERED, 1],
        inventory::count_packet(&changed),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::social::tests::{lobby, player};

    fn request(text: &[u8]) -> Vec<u8> {
        let mut p = vec![OPCODE, 1, text.len() as u8];
        p.extend_from_slice(text);
        p
    }

    fn give(lobby: &Lobby, account: &str, durability: u16, count: u16) {
        lobby
            .db
            .lock()
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES (?1,0,20,800075000,?2,?3)",
                rusqlite::params![account, durability, count],
            )
            .unwrap();
    }

    fn charges(lobby: &Lobby, account: &str) -> Option<u16> {
        lobby
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT durability FROM character_inventory WHERE account=?1 AND slot=0 AND item_id=800075000",
                [account],
                |r| r.get(0),
            )
            .ok()
    }

    #[test]
    fn request_layout_is_strict() {
        assert_eq!(parse(&request(b"hi")), Some(&b"hi"[..]));
        assert!(parse(&[OPCODE, 1, 0]).is_none());
        assert!(parse(&[OPCODE, 2, 1, b'a']).is_none());
        assert!(parse(&[OPCODE, 1, 2, b'a']).is_none());
        assert!(parse(&request(&[b'a'; 81])).is_none());
        assert!(parse(&request(b"a\nb")).is_none());
        assert!(parse(&request(&[b'a'; 80])).is_some());
    }

    #[test]
    fn shout_consumes_one_charge_and_reaches_everyone() {
        let lobby = lobby();
        let mut a = player(&lobby, "LogosA", 1, 60);
        let b = player(&lobby, "LogosB", 2, 60);
        lobby.social.lock().unwrap().take_queue(b.player_id);
        give(&lobby, "LogosA", 2, 1);
        let replies = process(&lobby, "LogosA", &mut a, &request(b"hello"));
        assert_eq!(replies[0], vec![OPCODE, 1, 1, 1]);
        assert_eq!(replies[1][0], 0x3d);
        assert_eq!(charges(&lobby, "LogosA"), Some(1));
        let mut banner = vec![OPCODE, 2, 14];
        banner.extend_from_slice(b"LogosA : hello");
        assert!(
            lobby
                .social
                .lock()
                .unwrap()
                .take_queue(b.player_id)
                .contains(&banner)
        );
        // The last charge removes the item; the next request has no item.
        let last = process(&lobby, "LogosA", &mut a, &request(b"x"));
        assert_eq!(last[0], vec![OPCODE, 1, 1, 1]);
        assert_eq!(charges(&lobby, "LogosA"), None);
        assert_eq!(
            process(&lobby, "LogosA", &mut a, &request(b"x")),
            vec![result(NO_ITEM)]
        );
    }

    #[test]
    fn missing_item_muted_and_dead_senders_change_nothing() {
        let lobby = lobby();
        let mut a = player(&lobby, "LogosC", 1, 60);
        let b = player(&lobby, "LogosD", 2, 60);
        lobby.social.lock().unwrap().take_queue(b.player_id);
        assert_eq!(
            process(&lobby, "LogosC", &mut a, &request(b"x")),
            vec![result(NO_ITEM)]
        );
        give(&lobby, "LogosC", 3, 1);
        lobby.social.lock().unwrap().chat_mutes.insert(
            "logosc".into(),
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        );
        let muted = process(&lobby, "LogosC", &mut a, &request(b"x"));
        assert_eq!(muted[0], result(FAILED));
        lobby.social.lock().unwrap().chat_mutes.clear();
        let hp = a.skills.hp;
        a.skills.hp = 0;
        assert_eq!(
            process(&lobby, "LogosC", &mut a, &request(b"x")),
            vec![result(FAILED)]
        );
        a.skills.hp = hp.max(1);
        // A stack (count != 1) is not a charged item and is refused.
        give(&lobby, "LogosC", 3, 2);
        assert_eq!(
            process(&lobby, "LogosC", &mut a, &request(b"x")),
            vec![result(NO_ITEM)]
        );
        assert_eq!(charges(&lobby, "LogosC"), Some(3));
        assert!(
            lobby
                .social
                .lock()
                .unwrap()
                .take_queue(b.player_id)
                .is_empty()
        );
    }
}
