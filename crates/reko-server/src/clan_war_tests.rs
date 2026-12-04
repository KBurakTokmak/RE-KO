//! Clan battles: challenge, answer, hostility, surrender and cleanup.
use super::{
    synchronize,
    tests::{lobby, player},
};
use crate::{clan_war, clans, lobby::Lobby, world_entry::Session};

fn chief(lobby: &Lobby, account: &str, nation: u8, name: &str) -> Session {
    let mut s = player(lobby, account, nation, 80);
    s.position.zone = nation;
    synchronize(lobby, account, &mut s);
    let mut p = vec![0x3c, 1];
    super::string(&mut p, name);
    clans::process(lobby, account, &mut s, &p);
    assert_ne!(s.clan.id, 0);
    synchronize(lobby, account, &mut s);
    s
}

fn sent(lobby: &Lobby, id: u16, prefix: &[u8]) -> Vec<Vec<u8>> {
    lobby
        .social
        .lock()
        .unwrap()
        .queues
        .get(&id)
        .map(|q| {
            q.iter()
                .filter(|p| p.starts_with(prefix))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn challenge(lobby: &Lobby, a: &mut Session, an: &str, b: &Session) {
    let mut p = vec![0x3c, 0x13];
    p.extend(b.player_id.to_le_bytes());
    clans::process(lobby, an, a, &p);
}

fn answer(lobby: &Lobby, b: &mut Session, bn: &str, a: &Session, yes: u8) {
    let mut p = vec![0x3c, 0x14, yes];
    p.extend(a.player_id.to_le_bytes());
    clans::process(lobby, bn, b, &p);
}

#[test]
fn battle_lifecycle_hostility_records_and_replays() {
    let lobby = lobby();
    let mut a = chief(&lobby, "WarA", 1, "WarClanA");
    let mut b = chief(&lobby, "WarB", 1, "WarClanB");
    let mut other_nation = chief(&lobby, "WarC", 2, "WarClanC");
    a.position.x = 5000;
    b.position.x = 5000;
    synchronize(&lobby, "WarA", &mut a);
    synchronize(&lobby, "WarB", &mut b);
    lobby.social.lock().unwrap().queues.clear();

    // Different nations are refused with kind 4.
    challenge(&lobby, &mut a, "WarA", &other_nation);
    assert_eq!(
        sent(&lobby, a.player_id, &[0x3c, 0x13]),
        vec![vec![0x3c, 0x13, 4]]
    );
    // Not hostile yet.
    assert!(!crate::pvp::is_hostile(
        &lobby.social.lock().unwrap(),
        &a.clone(),
        &b
    ));

    // Answers without a challenge are ignored.
    answer(&lobby, &mut b, "WarB", &a, 1);
    assert!(lobby.social.lock().unwrap().clan_wars.is_empty());

    challenge(&lobby, &mut a, "WarA", &b);
    let req = sent(&lobby, b.player_id, &[0x3c, 0x13, 1]);
    assert_eq!(req.len(), 1);
    assert_eq!(&req[0][3..5], &a.player_id.to_le_bytes());
    // A second challenge to the same chief is refused.
    challenge(&lobby, &mut a, "WarA", &b);
    assert!(sent(&lobby, a.player_id, &[0x3c, 0x13, 9]).len() == 1);

    // Wrong challenger id is ignored; decline reaches the challenger once.
    answer(&lobby, &mut b, "WarB", &other_nation, 1);
    assert!(lobby.social.lock().unwrap().clan_wars.is_empty());
    answer(&lobby, &mut b, "WarB", &a, 0);
    assert_eq!(sent(&lobby, a.player_id, &[0x3c, 0x13, 6]).len(), 1);
    answer(&lobby, &mut b, "WarB", &a, 1);
    assert!(lobby.social.lock().unwrap().clan_wars.is_empty(), "replay");

    // Accept.
    challenge(&lobby, &mut a, "WarA", &b);
    answer(&lobby, &mut b, "WarB", &a, 1);
    {
        let h = lobby.social.lock().unwrap();
        assert!(h.at_war(a.clan.id, b.clan.id) && h.at_war(b.clan.id, a.clan.id));
        assert!(crate::pvp::is_hostile(
            &h,
            &h.players[&a.player_id].s,
            &h.players[&b.player_id].s
        ));
    }
    // Allied clans and members of one party never fight in a clan battle.
    {
        let mut h = lobby.social.lock().unwrap();
        let (mut ally_a, mut ally_b) = (a.clone(), b.clone());
        ally_a.clan.alliance = a.clan.id;
        ally_b.clan.alliance = a.clan.id;
        assert!(!crate::pvp::is_hostile(&h, &ally_a, &ally_b));
        h.parties
            .insert(a.player_id, vec![a.player_id, b.player_id]);
        let same_party =
            crate::pvp::is_hostile(&h, &h.players[&a.player_id].s, &h.players[&b.player_id].s);
        h.parties.remove(&a.player_id);
        assert!(!same_party);
    }
    // In-war challenges are refused.
    challenge(&lobby, &mut a, "WarA", &b);
    assert!(sent(&lobby, a.player_id, &[0x3c, 0x13, 9]).len() >= 2);

    // The tick tells both chiefs their enemy exactly once.
    lobby.social.lock().unwrap().queues.clear();
    clan_war::tick(&lobby);
    clan_war::tick(&lobby);
    let mut expect = vec![0x3c, 0x16];
    expect.extend(b.clan.id.to_le_bytes());
    assert_eq!(sent(&lobby, a.player_id, &[0x3c, 0x16]), vec![expect]);
    assert_eq!(sent(&lobby, b.player_id, &[0x3c, 0x16]).len(), 1);

    // Moradon suspends the battle for that client and hostility.
    b.position.zone = 21;
    synchronize(&lobby, "WarB", &mut b);
    clan_war::tick(&lobby);
    assert_eq!(sent(&lobby, b.player_id, &[0x3c, 0x17, 2]).len(), 1);
    b.position.zone = 1;
    synchronize(&lobby, "WarB", &mut b);

    // Surrender by a non-war clan chief, then the real one.
    other_nation.position.zone = 2;
    clans::process(&lobby, "WarC", &mut other_nation, &[0x3c, 0x15]);
    assert_eq!(
        sent(&lobby, other_nation.player_id, &[0x3c, 0x13, 16]).len(),
        1
    );
    lobby.social.lock().unwrap().queues.clear();
    clans::process(&lobby, "WarB", &mut b, &[0x3c, 0x15]);
    let win = sent(&lobby, a.player_id, &[0x3c, 0x17, 1]);
    let lose = sent(&lobby, b.player_id, &[0x3c, 0x17, 3]);
    assert_eq!((win.len(), lose.len()), (1, 1));
    assert_eq!(&win[0][3..7], &[1, 0, 0, 0]);
    assert_eq!(&lose[0][3..7], &[0, 0, 1, 0]);
    assert!(lobby.social.lock().unwrap().clan_wars.is_empty());
    clan_war::tick(&lobby);
    assert!(sent(&lobby, a.player_id, &[0x3c, 0x17, 2]).is_empty());
    // A repeated surrender fails as "not in progress".
    clans::process(&lobby, "WarB", &mut b, &[0x3c, 0x15]);
    assert_eq!(sent(&lobby, b.player_id, &[0x3c, 0x13, 16]).len(), 1);
    let db = lobby.db.lock().unwrap();
    let record: (i64, i64) = db
        .query_row(
            "SELECT wins,losses FROM clan_war_records WHERE clan_id=?1",
            [a.clan.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(record, (1, 0));
}

#[test]
fn disbanding_a_clan_ends_the_battle() {
    let lobby = lobby();
    let mut a = chief(&lobby, "WarD", 1, "WarClanD");
    let mut b = chief(&lobby, "WarE", 1, "WarClanE");
    challenge(&lobby, &mut a, "WarD", &b);
    answer(&lobby, &mut b, "WarE", &a, 1);
    assert!(lobby.social.lock().unwrap().at_war(a.clan.id, b.clan.id));
    clans::process(&lobby, "WarD", &mut a, &[0x3c, 5]);
    assert!(lobby.social.lock().unwrap().clan_wars.is_empty());
}
