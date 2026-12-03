//! Gate levers (`K_OBJECTPOS` type 3) and gate click re-sync.
//!
//! The native client sends `WIZ_OBJECT_EVENT` `[0x33, index:u16, npc:u16]` when a
//! lever or gate object NPC is clicked within reach. Known 1453 server behavior:
//! a lever flips itself and the gate named by its control ID and broadcasts
//! `[0x33, type, 1, npc:u16, open:u8]` for each (type 3 lever, type 1 gate); the
//! client plays the door or lever animation from that packet and reads past the
//! end of any shorter reply. A refused click therefore gets a notice, never a
//! short object packet. Levers belong to a nation (`Belong`; 0 is neutral). In
//! Delos only the chief of the castle-owning clan may use them.
//!
//! RE-KO adaptation: the 1453 server also demands the commander fame of a war
//! zone lever and refuses neutral levers to everyone outside Delos. RE-KO has no
//! commander rank, so a war-zone lever works for any player of its nation
//! (neutral levers for both nations) while that zone's war runs.
use crate::{events::Gates, lobby::Lobby, world_entry::Session};
use rusqlite::OptionalExtension;

/// Who may pull a lever: `Ok` or the notice shown to the player.
pub(crate) fn lever_rule(
    gates: &Gates,
    zone: u8,
    belong: u8,
    nation: u8,
    admin: bool,
    castle_chief: bool,
) -> Result<(), &'static str> {
    if admin {
        return Ok(());
    }
    match zone {
        30 => {
            if !gates.siege_battle() {
                return Err("The castle gates only answer during the siege.");
            }
            if !castle_chief {
                return Err("Only the chief of the clan holding the castle may use this lever.");
            }
            Ok(())
        }
        61..=64 => {
            if gates.war.as_ref().is_none_or(|w| w.zone != zone) {
                return Err("The lever does not respond.");
            }
            nation_rule(belong, nation)
        }
        _ => nation_rule(belong, nation),
    }
}

fn nation_rule(belong: u8, nation: u8) -> Result<(), &'static str> {
    if belong == 0 || belong == nation {
        Ok(())
    } else {
        Err("This lever belongs to the other nation.")
    }
}

/// `(Belong, ControlNpcID)` of a type 3 object in `zone`.
fn lever_row(lobby: &Lobby, zone: u8, index: u16) -> Option<(u8, u16)> {
    lobby
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT CAST(json_extract(data,'$.Belong') AS INTEGER),CAST(json_extract(data,'$.ControlNpcID') AS INTEGER)
            FROM world_reference_rules WHERE table_name='K_OBJECTPOS' AND rule_id=?1
            AND CAST(json_extract(data,'$.Type') AS INTEGER)=3",
            [u32::from(zone) * 100000 + u32::from(index)],
            |r| Ok((r.get::<_, Option<u8>>(0)?.unwrap_or(0), r.get::<_, u16>(1)?)),
        )
        .optional()
        .ok()
        .flatten()
}

/// Handles a lever click; `Err` is the notice for the player. On success the
/// lever and its gate are flipped and broadcast to everyone who sees them.
pub(crate) fn lever(
    lobby: &Lobby,
    account: &str,
    s: &Session,
    index: u16,
    npc: u16,
) -> Result<(), &'static str> {
    if !s.entered || s.zone_loading || s.skills.hp == 0 {
        return Err("The lever is unavailable.");
    }
    let zone = s.position.zone;
    let lever = lobby
        .merchants
        .iter()
        .find(|m| {
            m.kind == 55
                && m.is_object()
                && m.zone() == zone
                && m.prototype == index
                && (npc == 0 || m.id == npc)
                && m.nearby(s)
        })
        .ok_or("The lever is out of reach.")?;
    let (belong, control) = lever_row(lobby, zone, index).ok_or("The lever does not respond.")?;
    let gate = lobby
        .merchants
        .iter()
        .find(|m| m.kind == 50 && m.is_object() && m.zone() == zone && m.prototype == control)
        .ok_or("The lever is not connected to a gate.")?;
    let gates = lobby.events.lock().unwrap().gates();
    let chief = zone == 30
        && !s.is_admin
        && crate::castle_tax::authorized(&lobby.db.lock().unwrap(), account, s.character.slot);
    lever_rule(
        &gates,
        zone,
        belong,
        s.character.nation(),
        s.is_admin,
        chief,
    )?;
    let open = lever.toggle_gate();
    gate.set_gate_open(open);
    crate::war_gates::broadcast(lobby, lever, &lever.gate_packet(open));
    crate::war_gates::broadcast(lobby, gate, &gate.gate_packet(open));
    tracing::info!(character=%s.character.name, zone, index, open, "gate lever used");
    Ok(())
}

/// Current-state reply for a click on a gate object, so the client never waits
/// on or misreads an object event. `None` when the gate is not in reach.
pub(crate) fn gate_state(lobby: &Lobby, s: &Session, index: u16, npc: u16) -> Option<Vec<u8>> {
    lobby
        .merchants
        .iter()
        .find(|m| {
            matches!(m.kind, 50 | 52)
                && m.is_object()
                && m.zone() == s.position.zone
                && m.prototype == index
                && (npc == 0 || m.id == npc)
                && m.nearby(s)
        })
        .map(|m| m.gate_packet(m.gate_is_open()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{SiegeGate, WarGate};

    fn war(zone: u8) -> Gates {
        Gates {
            war: Some(WarGate {
                zone,
                entry_open: true,
                loser: None,
                level_min: 35,
                level_max: 83,
                nation_cap: 150,
                np_kill: 64,
                np_death: 50,
                lockout: vec![],
            }),
            ..Gates::default()
        }
    }

    #[test]
    fn war_levers_need_their_war_and_nation() {
        assert!(lever_rule(&war(61), 61, 1, 1, false, false).is_ok());
        assert!(lever_rule(&war(61), 61, 2, 1, false, false).is_err());
        assert!(lever_rule(&war(61), 61, 0, 1, false, false).is_ok());
        assert!(lever_rule(&war(61), 61, 0, 2, false, false).is_ok());
        assert!(lever_rule(&war(62), 61, 1, 1, false, false).is_err());
        assert!(lever_rule(&Gates::default(), 63, 1, 1, false, false).is_err());
        assert!(lever_rule(&Gates::default(), 63, 2, 1, true, false).is_ok());
    }

    #[test]
    fn castle_levers_need_the_siege_and_the_owner_chief() {
        let siege = |battle| Gates {
            siege: Some(SiegeGate { battle, owner: 7 }),
            ..Gates::default()
        };
        assert!(lever_rule(&siege(true), 30, 0, 1, false, true).is_ok());
        assert!(lever_rule(&siege(true), 30, 0, 1, false, false).is_err());
        assert!(lever_rule(&siege(false), 30, 0, 1, false, true).is_err());
        assert!(lever_rule(&Gates::default(), 30, 0, 1, false, true).is_err());
        assert!(lever_rule(&Gates::default(), 30, 0, 1, true, false).is_ok());
    }

    #[test]
    fn ordinary_levers_use_the_nation_rule_only() {
        assert!(lever_rule(&Gates::default(), 31, 1, 1, false, false).is_ok());
        assert!(lever_rule(&Gates::default(), 31, 1, 2, false, false).is_err());
    }

    fn place(lobby: &mut Lobby, zone: u8, rows: &[(u16, u8, u8, u16, u8, u16)]) {
        // (index, object type, NPC type, control, belong, Status)
        {
            let db = lobby.db.lock().unwrap();
            for &(index, typ, kind, control, belong, status) in rows {
                let npc = serde_json::json!({"sSid":index,"sPid":index,"strName":"Map object","byType":kind,"iSellingGroup":0,"sLevel":60,"sSize":100});
                let object = serde_json::json!({"ZoneID":zone,"sIndex":index,"Type":typ,"Belong":belong,"ControlNpcID":control,"Status":status,"PosX":100,"PosY":0,"PosZ":100});
                db.execute(
                    "INSERT OR REPLACE INTO world_reference_rules VALUES('OBJECT_NPC',?1,?2)",
                    rusqlite::params![index, npc.to_string()],
                )
                .unwrap();
                db.execute(
                    "INSERT INTO world_reference_rules VALUES('K_OBJECTPOS',?1,?2)",
                    rusqlite::params![
                        u32::from(zone) * 100000 + u32::from(index),
                        object.to_string()
                    ],
                )
                .unwrap();
            }
        }
        lobby.merchants = crate::shops::load_objects(&lobby.db.lock().unwrap()).unwrap();
    }

    #[test]
    fn lever_flips_its_gate_for_the_right_nation_and_replays_state() {
        let mut lobby = crate::social::tests::lobby();
        place(
            &mut lobby,
            31,
            &[(604, 1, 50, 0, 1, 1), (605, 3, 55, 604, 1, 1)],
        );
        assert_eq!(lobby.merchants.len(), 2);
        let (gate, lever_npc) = (&lobby.merchants[0], &lobby.merchants[1]);
        assert_eq!((gate.kind, lever_npc.kind), (50, 55));
        let mut karus = crate::social::tests::player(&lobby, "karus", 1, 70);
        let mut elmo = crate::social::tests::player(&lobby, "elmo", 2, 70);
        for s in [&mut karus, &mut elmo] {
            s.position = lever_npc.position;
        }
        let lever_id = lever_npc.id;
        let gate_id = gate.id;
        {
            let mut hub = lobby.social.lock().unwrap();
            hub.players.get_mut(&karus.player_id).unwrap().s.position = karus.position;
            hub.take_queue(karus.player_id);
        }
        assert!(lever(&lobby, "elmo", &elmo, 605, lever_id).is_err());
        assert!(gate.gate_is_open());
        let mut far = karus.position;
        far.x += 150;
        let near = karus.position;
        karus.position = far;
        assert!(lever(&lobby, "karus", &karus, 605, lever_id).is_err());
        karus.position = near;
        assert!(
            lever(&lobby, "karus", &karus, 605, 1).is_err(),
            "wrong NPC id"
        );
        lever(&lobby, "karus", &karus, 605, lever_id).unwrap();
        assert!(!gate.gate_is_open() && !lobby.merchants[1].gate_is_open());
        let sent = lobby.social.lock().unwrap().take_queue(karus.player_id);
        let mut expected = vec![0x33, 1, 1];
        expected.extend(gate_id.to_le_bytes());
        expected.push(0);
        assert!(sent.contains(&expected));
        let mut lever_packet = vec![0x33, 3, 1];
        lever_packet.extend(lever_id.to_le_bytes());
        lever_packet.push(0);
        assert!(sent.contains(&lever_packet));
        // A click on the gate itself replays its current state.
        assert_eq!(gate_state(&lobby, &karus, 604, gate_id), Some(expected));
        lever(&lobby, "karus", &karus, 605, lever_id).unwrap();
        assert!(lobby.merchants[0].gate_is_open());
    }

    #[test]
    fn event_zone_doors_return_to_their_table_state_when_the_event_is_idle() {
        let mut lobby = crate::social::tests::lobby();
        place(
            &mut lobby,
            61,
            &[
                (1100, 1, 50, 0, 1, 1),
                (2100, 3, 55, 1100, 1, 1),
                (4100, 1, 52, 0, 1, 1),
            ],
        );
        place(
            &mut lobby,
            30,
            &[(561, 1, 50, 0, 0, 1), (551, 1, 52, 0, 0, 1)],
        );
        let _ = lobby.merchants.len();
        for npc in &lobby.merchants {
            npc.toggle_gate();
        }
        assert!(lobby.merchants.iter().all(|m| !m.gate_is_open()));
        crate::war_gates::sync(
            &lobby,
            &lobby.events.lock().unwrap(),
            chrono::Local::now().naive_local(),
        );
        for npc in &lobby.merchants {
            // The idle prison door is released open; plain doors, levers and the
            // Delos doors return to Status 1; the static Delos safety gate stays.
            assert_eq!(
                npc.gate_is_open(),
                npc.kind != 52 || npc.zone() != 30,
                "{}",
                npc.id
            );
        }
    }
}
