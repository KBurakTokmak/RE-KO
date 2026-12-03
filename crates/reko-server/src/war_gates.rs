//! Native timed prison doors and winner-only Lunar War invasion gates.
use crate::{
    events::Controller, lobby::Lobby, movement::Position, shops::Merchant, world_entry::Session,
};
use chrono::NaiveDateTime;

/// Sends an object packet to every loaded player who sees the object.
pub(crate) fn broadcast(lobby: &Lobby, npc: &Merchant, packet: &[u8]) {
    let mut hub = lobby.social.lock().unwrap();
    let recipients: Vec<_> = hub
        .players
        .iter()
        .filter(|(_, p)| p.s.entered && !p.s.zone_loading && npc.visible_from(p.s.position))
        .map(|(&id, _)| id)
        .collect();
    hub.send_many(&recipients, packet);
}

/// Gates and levers of an event zone follow their event: outside it they sit at
/// their table state, so every war and siege starts from the same doors.
fn event_idle(gates: &crate::events::Gates, zone: u8) -> bool {
    match zone {
        61..=64 => gates.war.as_ref().is_none_or(|w| w.zone != zone),
        30 => !gates.siege_battle(),
        _ => false,
    }
}

pub(crate) fn sync(lobby: &Lobby, controller: &Controller, now: NaiveDateTime) {
    let gates = controller.gates();
    for npc in &lobby.merchants {
        let zone = npc.zone();
        let open = match npc.kind {
            52 | 53 if (61..=64).contains(&zone) => {
                if npc.kind == 52 {
                    controller.prison_open(zone, now)
                } else {
                    gates
                        .war
                        .as_ref()
                        .is_some_and(|w| w.entry_open && w.zone == zone && gates.invasion.is_some())
                }
            }
            50 | 55 if npc.is_object() && event_idle(&gates, zone) => npc.home_status != 0,
            _ => continue,
        };
        if let Some(packet) = npc.set_gate_open(open) {
            broadcast(lobby, npc, &packet);
        }
    }
}

fn destination(
    gates: &crate::events::Gates,
    s: &Session,
    npc: &Merchant,
) -> anyhow::Result<Position> {
    anyhow::ensure!(
        s.entered && !s.zone_loading && s.skills.hp > 0 && npc.kind == 53 && npc.nearby(s),
        "Victory Gate is unavailable."
    );
    let war = gates
        .war
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("The war is closed."))?;
    let nation = s.character.nation();
    anyhow::ensure!(
        war.entry_open
            && war.zone == s.position.zone
            && matches!(nation, 1 | 2)
            && war.loser == Some(3 - nation)
            && gates.invasion == Some(3 - nation),
        "Only the victorious nation may invade."
    );
    // Known 1453 Victory Gate destinations, distinct from normal town starts.
    Ok(if nation == 1 {
        Position {
            zone: 2,
            x: 2220,
            z: 18460,
            y: 0,
        }
    } else {
        Position {
            zone: 1,
            x: 18650,
            z: 1680,
            y: 0,
        }
    })
}

fn travel(
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
    npc: &Merchant,
) -> anyhow::Result<Vec<u8>> {
    let controller = lobby.events.lock().unwrap();
    let position = destination(&controller.gates(), s, npc)?;
    crate::travel::save_destination(
        &lobby.db.lock().unwrap(),
        account,
        s.character.slot,
        s.position.zone,
        position,
        lobby.skills.as_ref(),
    )?;
    let packet = crate::travel::begin(lobby, s, position);
    drop(controller);
    Ok(packet)
}

pub(crate) async fn enter(
    sock: &mut tokio::net::TcpStream,
    peer: std::net::SocketAddr,
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
    npc: &Merchant,
) {
    let packet = match travel(lobby, account, s, npc) {
        Ok(packet) => packet,
        Err(error) => crate::chat::packet(
            7,
            s.character.nation(),
            u16::MAX,
            "",
            error.to_string().as_bytes(),
        ),
    };
    super::send_response(sock, peer, &None, &packet, "WAR_VICTORY_GATE").await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        events::{Gates, WarGate},
        population::Spawn,
    };
    fn gate(nation: u8) -> Merchant {
        crate::shops::merchant(Spawn {
            id: 12000,
            monster: false,
            position: Position {
                zone: 61,
                x: 1000,
                z: 1000,
                y: 0,
            },
            prototype: 10510,
            appearance: 30100,
            name: "Victory Gate".into(),
            kind: 53,
            group: 0,
            nation,
            level: 60,
            size: 100,
            weapons: [0; 2],
            direction: 0,
            bounds: [1000; 4],
            hp: 100,
            armor: 0,
            resistance: [0; 6],
            respawn_ms: 1000,
            regen_type: 0,
            move_type: 0,
            route: None,
        })
    }
    fn policy(loser: u8) -> Gates {
        Gates {
            war: Some(WarGate {
                zone: 61,
                entry_open: true,
                loser: Some(loser),
                level_min: 35,
                level_max: 83,
                nation_cap: 150,
                np_kill: 64,
                np_death: 50,
                lockout: vec![],
            }),
            invasion: Some(loser),
            ..Gates::default()
        }
    }
    #[test]
    fn victory_gate_checks_result_nation_range_zone_and_life() {
        let lobby = crate::social::tests::lobby();
        for nation in [1, 2] {
            let mut s =
                crate::social::tests::player(&lobby, &format!("invader{nation}"), nation, 80);
            let gate = gate(3 - nation);
            s.position = gate.position;
            let gates = policy(3 - nation);
            let position = destination(&gates, &s, &gate).unwrap();
            assert_eq!(
                position,
                if nation == 1 {
                    Position {
                        zone: 2,
                        x: 2220,
                        z: 18460,
                        y: 0,
                    }
                } else {
                    Position {
                        zone: 1,
                        x: 18650,
                        z: 1680,
                        y: 0,
                    }
                }
            );
            assert!(destination(&Gates::default(), &s, &gate).is_err());
            assert!(destination(&policy(nation), &s, &gate).is_err());
            let mut closing = gates.clone();
            closing.war.as_mut().unwrap().entry_open = false;
            assert!(destination(&closing, &s, &gate).is_err());
            let mut closed = gates.clone();
            closed.invasion = None;
            assert!(destination(&closed, &s, &gate).is_err());
            s.position.x += 101;
            assert!(destination(&gates, &s, &gate).is_err());
            s.position = gate.position;
            s.position.zone = 62;
            assert!(destination(&gates, &s, &gate).is_err());
            s.position = gate.position;
            s.zone_loading = true;
            assert!(destination(&gates, &s, &gate).is_err());
            s.zone_loading = false;
            s.skills.hp = 0;
            assert!(destination(&gates, &s, &gate).is_err());
        }
    }
    #[test]
    fn object_gate_flags_match_reentry_spawn_and_do_not_repeat() {
        let gate = gate(1);
        assert_eq!(
            gate.set_gate_open(true),
            Some(vec![0x33, 1, 1, 0xe0, 0x2e, 1])
        );
        assert!(gate.set_gate_open(true).is_none());
        let packet = gate.spawn();
        let at = packet.len() - 10;
        assert_eq!(&packet[at..at + 4], &1u32.to_le_bytes());
        assert_eq!(
            gate.set_gate_open(false),
            Some(vec![0x33, 1, 1, 0xe0, 0x2e, 0])
        );
    }
}

#[cfg(test)]
#[test]
fn prison_objects_load_and_reserve_their_native_ids() {
    let lobby = crate::social::tests::lobby();
    let db = lobby.db.lock().unwrap();
    for (zone, id, kind, typ) in [
        (30, 541, 60, 8),
        (61, 4100, 52, 1),
        (62, 4200, 52, 1),
        (63, 4100, 52, 1),
        (61, 3100, 50, 6),
    ] {
        let npc = serde_json::json!({"sSid":id,"sPid":id,"strName":"Map object","byType":kind,"iSellingGroup":0,"sLevel":60,"sSize":100});
        let object = serde_json::json!({"ZoneID":zone,"sIndex":id,"Type":typ,"Status":1,"PosX":100,"PosY":0,"PosZ":100});
        db.execute(
            "INSERT OR REPLACE INTO world_reference_rules VALUES('OBJECT_NPC',?1,?2)",
            rusqlite::params![id, npc.to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO world_reference_rules VALUES('K_OBJECTPOS',?1,?2)",
            rusqlite::params![zone * 100000 + id, object.to_string()],
        )
        .unwrap();
    }
    let objects = crate::shops::load_objects(&db).unwrap();
    assert_eq!(objects.len(), 4);
    assert_eq!(objects[0].prototype, 541, "existing artifact ID is stable");
    assert_eq!(objects[0].id, 30000);
    let reserved = crate::gm_spawn::reserved_ids(&db).unwrap();
    for npc in objects {
        assert_eq!(reserved.contains(&npc.id), npc.kind == 52);
    }
}
