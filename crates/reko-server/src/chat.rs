//! v1453 chat framing; party/clan routing uses the shared social registry.

use crate::{movement::Position, world_entry::Session};

pub(crate) const MERCHANT_CHANNEL: u8 = 14;
/// Commander chat, sent by the native client only for the war captain rank.
pub(crate) const COMMAND_CHANNEL: u8 = 13;

#[derive(Clone)]
pub(crate) struct Message {
    pub channel: u8,
    pub position: Position,
    pub packet: Vec<u8>,
}

impl Message {
    pub fn visible_to(&self, session: &Session) -> bool {
        if !session.entered || self.position.zone != session.position.zone {
            return false;
        }
        if self.channel == 5 {
            return true;
        }
        let dx = f32::from(self.position.x) - f32::from(session.position.x);
        let dz = f32::from(self.position.z) - f32::from(session.position.z);
        dx.hypot(dz) <= 500.0
    }
}

/// Owner rule: player commands are typed as `cmd <command>` in All chat so
/// ordinary chat that starts with a command word is never swallowed. Slash and
/// `+` spellings also reach the handlers; they cannot be ordinary chat (the
/// native client keeps unknown slash commands, the local client hook forwards
/// `/autoloot`).
pub(crate) const PLAYER_PREFIX: &str = "cmd";

/// Help text for an unknown or empty `cmd`.
pub(crate) const PLAYER_HELP: &str = "Player commands: cmd autoloot [on|off], cmd quests, cmd quest <id>, cmd questcancel <id>, cmd rename, cmd town, cmd donate <NP>, cmd donations, cmd clancontribution [on|off], cmd bdw";

/// A player command line: the text for the handlers and whether it came with
/// the `cmd` prefix. `None` for ordinary chat.
pub(crate) fn player_command(text: &[u8]) -> Option<(&[u8], bool)> {
    let text = text.trim_ascii();
    if text.first().is_some_and(|b| matches!(b, b'/' | b'+')) {
        return Some((text, false));
    }
    let prefix = PLAYER_PREFIX.as_bytes();
    let head = text.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let rest = &text[prefix.len()..];
    if !rest.is_empty() && !rest[0].is_ascii_whitespace() {
        return None;
    }
    Some((rest.trim_ascii(), true))
}

pub(crate) fn parse(payload: &[u8]) -> Option<(u8, &[u8])> {
    if payload.len() < 4
        || payload[0] != 0x10
        || !matches!(
            payload[1],
            1 | 2 | 3 | 5 | 6 | 15 | COMMAND_CHANNEL | MERCHANT_CHANNEL
        )
    {
        return None;
    }
    let len = u16::from_le_bytes([payload[2], payload[3]]) as usize;
    if len == 0 || len > 256 || payload.len() != len + 4 {
        return None;
    }
    let text = &payload[4..];
    if text.iter().any(|byte| *byte < 0x20 || *byte == 0x7F) {
        return None;
    }
    Some((payload[1], text))
}

pub(crate) fn packet(channel: u8, nation: u8, player_id: u16, name: &str, text: &[u8]) -> Vec<u8> {
    let mut packet = vec![0x10, channel, nation];
    packet.extend_from_slice(&player_id.to_le_bytes());
    packet.push(name.len() as u8);
    packet.extend_from_slice(name.as_bytes());
    packet.extend_from_slice(&(text.len() as u16).to_le_bytes());
    packet.extend_from_slice(text);
    packet
}

#[cfg(test)]
mod tests {
    #[test]
    fn player_commands_need_the_cmd_prefix_or_a_slash() {
        use super::player_command;
        assert_eq!(
            player_command(b"cmd donate 100"),
            Some((&b"donate 100"[..], true))
        );
        assert_eq!(
            player_command(b"  CMD quests "),
            Some((&b"quests"[..], true))
        );
        assert_eq!(player_command(b"cmd"), Some((&b""[..], true)));
        assert_eq!(
            player_command(b"/autoloot on"),
            Some((&b"/autoloot on"[..], false))
        );
        assert_eq!(player_command(b"+bdw"), Some((&b"+bdw"[..], false)));
        for chat in [
            &b"donate 100"[..],
            b"donations are welcome",
            b"quests?",
            b"cmdx",
            b"commander",
        ] {
            assert_eq!(player_command(chat), None);
        }
    }

    use super::*;
    #[test]
    fn captured_request_has_distinct_server_sender_fields() {
        let request = b"\x10\x01\x09\x00asdasdasd";
        assert_eq!(parse(request), Some((1, &b"asdasdasd"[..])));
        assert_eq!(
            packet(1, 1, 7, "admin", b"test"),
            b"\x10\x01\x01\x07\x00\x05admin\x04\x00test"
        );
        for end in 0..request.len() {
            assert!(parse(&request[..end]).is_none());
        }
    }

    #[test]
    fn commander_chat_is_accepted_for_the_server_to_gate() {
        assert_eq!(
            parse(b"\x10\x0d\x06\x00attack"),
            Some((COMMAND_CHANNEL, b"attack".as_slice()))
        );
    }

    #[test]
    fn parses_native_merchant_advert_with_coordinates() {
        assert_eq!(
            parse(b"\x10\x0e\x17\x00test(Location:992,1051)"),
            Some((MERCHANT_CHANNEL, b"test(Location:992,1051)".as_slice()))
        );
    }

    #[test]
    fn all_chat_and_shout_reach_opposite_nation_in_same_zone() {
        let mut elmo = Session::new(crate::characters::Character {
            slot: 0,
            name: "ElmoPeer".into(),
            race: 11,
            class: 206,
            face: 0,
            hair: 0,
            stats: [60; 5],
        })
        .unwrap();
        elmo.entered = true;
        elmo.position = Position {
            zone: 21,
            x: 3200,
            z: 4000,
            y: 0,
        };
        let all = Message {
            channel: 1,
            position: Position {
                zone: 21,
                x: 3300,
                z: 4000,
                y: 0,
            },
            packet: packet(1, 1, 7, "KarusPeer", b"hello"),
        };
        assert!(all.visible_to(&elmo));
        let far = Message {
            position: Position {
                zone: 21,
                x: 3800,
                z: 4000,
                y: 0,
            },
            ..all.clone()
        };
        assert!(!far.visible_to(&elmo));
        let shout = Message { channel: 5, ..far };
        assert!(shout.visible_to(&elmo));
        let other_zone = Message {
            position: Position {
                zone: 1,
                x: 3200,
                z: 4000,
                y: 0,
            },
            ..all
        };
        assert!(!other_zone.visible_to(&elmo));
    }
}
