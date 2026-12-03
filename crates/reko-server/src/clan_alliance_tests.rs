//! Clan alliances, alliance chat and clan ranking.
use super::{
    string, synchronize,
    tests::{lobby, player},
};
use crate::{clan_alliance, clan_ranking, clans, lobby::Lobby, world_entry::Session};

fn make_clan(lobby: &Lobby, account: &str, nation: u8, name: &str) -> Session {
    let mut s = player(lobby, account, nation, 80);
    s.position.zone = nation;
    synchronize(lobby, account, &mut s);
    let mut p = vec![0x3c, 1];
    string(&mut p, name);
    clans::process(lobby, account, &mut s, &p);
    assert_ne!(s.clan.id, 0, "clan {name} created");
    lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO clan_progress VALUES(?1,2,0) ON CONFLICT(clan_id) DO UPDATE SET rank=2,cape=0",
            [s.clan.id],
        )
        .unwrap();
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

fn invite(lobby: &Lobby, from: &mut Session, account: &str, to: &mut Session, to_account: &str) {
    let mut p = vec![0x3c, 0x1e];
    p.extend(to.player_id.to_le_bytes());
    clans::process(lobby, account, from, &p);
    clans::process(lobby, to_account, to, &[0x3c, 0x1d, 1]);
    synchronize(lobby, account, from);
    synchronize(lobby, to_account, to);
}

#[test]
fn alliance_lifecycle_chat_cape_list_limits_and_disband_cleanup() {
    let lobby = lobby();
    let mut a = make_clan(&lobby, "AllyMain", 1, "MainClan");
    let mut b = make_clan(&lobby, "AllySub", 1, "SubClan");
    let mut c = make_clan(&lobby, "AllyMerc", 1, "MercClan");
    let mut d = make_clan(&lobby, "AllyMerc2", 1, "MercTwo");
    let mut e = make_clan(&lobby, "AllyFifth", 1, "FifthClan");
    let mut enemy = make_clan(&lobby, "AllyEnemy", 2, "EnemyClan");
    lobby.social.lock().unwrap().queues.clear();

    // A non-promoted chief cannot create; the creator packet reports failure.
    let mut raw = player(&lobby, "AllyRaw", 1, 80);
    raw.position.zone = 1;
    synchronize(&lobby, "AllyRaw", &mut raw);
    let mut p = vec![0x3c, 1];
    string(&mut p, "RawClan");
    clans::process(&lobby, "AllyRaw", &mut raw, &p);
    clans::process(&lobby, "AllyRaw", &mut raw, &[0x3c, 0x1c, 0, 0]);
    assert_eq!(
        sent(&lobby, raw.player_id, &[0x3c, 0x1c]).last().unwrap(),
        &[0x3c, 0x1c, 0]
    );

    // Opposite nation target is refused with the nation error.
    let mut p = vec![0x3c, 0x1e];
    p.extend(enemy.player_id.to_le_bytes());
    clans::process(&lobby, "AllyMain", &mut a, &p);
    assert_eq!(
        sent(&lobby, a.player_id, &[0x3c, 2]).last().unwrap(),
        &[0x3c, 2, 4]
    );
    assert_eq!(a.clan.alliance, 0, "refused invite never created anything");

    invite(&lobby, &mut a, "AllyMain", &mut b, "AllySub");
    assert_eq!(a.clan.alliance, a.clan.id);
    assert_eq!(b.clan.alliance, a.clan.id);
    assert!(!sent(&lobby, a.player_id, &[0x3c, 0x1c, 1]).is_empty());
    let joined = sent(&lobby, b.player_id, &[0x3c, 0x1e, 1]);
    assert_eq!(joined.len(), 1);
    assert_eq!(&joined[0][3..5], &a.clan.id.to_le_bytes());
    assert_eq!(&joined[0][5..7], &b.clan.id.to_le_bytes());

    // MYINFO and player IN carry the alliance id.
    {
        let h = lobby.social.lock().unwrap();
        let info = h.players[&b.player_id]
            .s
            .my_info(&crate::world_entry::Bootstrap { next_level_exp: 50 });
        let id = a.clan.id.to_le_bytes();
        assert!(
            info.windows(5)
                .any(|w| w[..2] == b.clan.id.to_le_bytes() && w[2] == 1 && w[3..5] == id)
        );
        let user_in = h.user_in(b.player_id);
        assert!(user_in.windows(3).any(|w| w[0] == 1 && w[1..3] == id));
    }

    // A replayed answer, a stranger's answer and a wrong consent do nothing.
    clans::process(&lobby, "AllySub", &mut b, &[0x3c, 0x1d, 1]);
    clans::process(&lobby, "AllyMerc", &mut c, &[0x3c, 0x1d, 1]);
    assert_eq!(c.clan.alliance, 0);

    invite(&lobby, &mut a, "AllyMain", &mut c, "AllyMerc");
    invite(&lobby, &mut a, "AllyMain", &mut d, "AllyMerc2");
    assert_eq!(
        clan_alliance::clans_of(&lobby.db.lock().unwrap(), a.clan.id)
            .unwrap()
            .len(),
        4
    );
    // Fifth clan: alliance full.
    let mut p = vec![0x3c, 0x1e];
    p.extend(e.player_id.to_le_bytes());
    clans::process(&lobby, "AllyMain", &mut a, &p);
    assert_eq!(
        sent(&lobby, a.player_id, &[0x3c, 2]).last().unwrap(),
        &[0x3c, 2, 8]
    );
    assert!(
        !lobby
            .social
            .lock()
            .unwrap()
            .alliance_invites
            .contains_key(&e.player_id)
    );
    // A member clan's chief cannot invite.
    let mut p = vec![0x3c, 0x1e];
    p.extend(e.player_id.to_le_bytes());
    clans::process(&lobby, "AllySub", &mut b, &p);
    assert_eq!(
        sent(&lobby, b.player_id, &[0x3c, 2]).last().unwrap(),
        &[0x3c, 2, 6]
    );

    // List.
    lobby.social.lock().unwrap().queues.clear();
    clans::process(&lobby, "AllySub", &mut b, &[0x3c, 0x22, 0]);
    let list = &sent(&lobby, b.player_id, &[0x3c, 0x22])[0];
    assert_eq!(list[2], 4);
    assert_eq!(&list[3..5], &a.clan.id.to_le_bytes());

    // Alliance chat reaches every allied clan, never the outsider.
    for s in [&mut a, &mut b, &mut c, &mut d] {
        let name = s.character.name.clone();
        synchronize(&lobby, &name, s);
    }
    {
        let mut h = lobby.social.lock().unwrap();
        h.queues.clear();
        assert!(h.chat(d.player_id, 15, b"hello allies"));
        assert!(
            h.queues[&a.player_id]
                .iter()
                .any(|p| p.ends_with(b"hello allies"))
        );
        assert!(
            h.queues[&c.player_id]
                .iter()
                .any(|p| p.ends_with(b"hello allies"))
        );
        assert!(!h.queues.get(&e.player_id).is_some_and(|q| !q.is_empty()));
        assert!(!h.chat(e.player_id, 15, b"alone"));
    }

    // Allies are not hostile during the siege; outsiders are.
    assert!(a.clan.allied_with(&d.clan));
    assert!(!a.clan.allied_with(&e.clan));

    // Only the main chief expels; the expelled clan is cleared.
    let mut p = vec![0x3c, 0x20];
    p.extend(c.clan.id.to_le_bytes());
    clans::process(&lobby, "AllySub", &mut b, &p);
    assert_eq!(
        clan_alliance::clans_of(&lobby.db.lock().unwrap(), a.clan.id)
            .unwrap()
            .len(),
        4
    );
    clans::process(&lobby, "AllyMain", &mut a, &p);
    synchronize(&lobby, "AllyMerc", &mut c);
    assert_eq!(c.clan.alliance, 0);
    assert!(!sent(&lobby, c.player_id, &[0x3c, 0x20, 1]).is_empty());

    // A member leaves; its slot is reusable.
    clans::process(&lobby, "AllySub", &mut b, &[0x3c, 0x1f]);
    synchronize(&lobby, "AllySub", &mut b);
    assert_eq!(b.clan.alliance, 0);
    invite(&lobby, &mut a, "AllyMain", &mut e, "AllyFifth");
    assert_eq!(e.clan.alliance, a.clan.id);

    // Disbanding a member clan removes it from the alliance.
    clans::process(&lobby, "AllyFifth", &mut e, &[0x3c, 5]);
    assert_eq!(
        clan_alliance::clans_of(&lobby.db.lock().unwrap(), a.clan.id).unwrap(),
        [a.clan.id, d.clan.id]
    );
    // Disbanding the main clan dissolves the alliance for the rest.
    clans::process(&lobby, "AllyMain", &mut a, &[0x3c, 5]);
    synchronize(&lobby, "AllyMerc2", &mut d);
    assert_eq!(d.clan.alliance, 0);
    let db = lobby.db.lock().unwrap();
    for table in ["clan_alliances", "clan_alliance_members"] {
        let n: u32 = db
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "{table}");
    }
    drop(db);
    let _ = &mut enemy;
}

#[test]
fn cape_follows_the_main_clan_and_stale_or_declined_invites_are_dropped() {
    let lobby = lobby();
    let mut a = make_clan(&lobby, "CapeMain", 1, "CapeMainClan");
    let mut b = make_clan(&lobby, "CapeSub", 1, "CapeSubClan");
    lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "UPDATE clan_progress SET cape=7 WHERE clan_id=?1",
            [a.clan.id],
        )
        .unwrap();
    let mut p = vec![0x3c, 0x1e];
    p.extend(b.player_id.to_le_bytes());
    clans::process(&lobby, "CapeMain", &mut a, &p);
    clans::process(&lobby, "CapeSub", &mut b, &[0x3c, 0x1d, 0]);
    assert!(lobby.social.lock().unwrap().alliance_invites.is_empty());
    synchronize(&lobby, "CapeSub", &mut b);
    assert_eq!(b.clan.alliance, 0);
    invite(&lobby, &mut a, "CapeMain", &mut b, "CapeSub");
    assert_eq!(b.clan.cape, 7);
    // Expired invitation.
    clans::process(&lobby, "CapeSub", &mut b, &[0x3c, 0x1f]);
    let mut p = vec![0x3c, 0x1e];
    p.extend(b.player_id.to_le_bytes());
    clans::process(&lobby, "CapeMain", &mut a, &p);
    lobby
        .social
        .lock()
        .unwrap()
        .alliance_invites
        .get_mut(&b.player_id)
        .unwrap()
        .2 = 0;
    clans::process(&lobby, "CapeSub", &mut b, &[0x3c, 0x1d, 1]);
    synchronize(&lobby, "CapeSub", &mut b);
    assert_eq!(b.clan.alliance, 0);
}

#[test]
fn clan_ranking_is_per_nation_top_five_and_reports_changes() {
    let clans_in = [
        (1u16, 1u8, 900u64),
        (2, 1, 900),
        (3, 1, 100),
        (4, 1, 700),
        (5, 1, 600),
        (6, 1, 500),
        (7, 1, 400),
        (15001, 2, 10),
    ];
    let r = clan_ranking::positions(&clans_in);
    assert_eq!(r[&1], 1);
    assert_eq!(r[&2], 2, "ties go to the older clan");
    assert_eq!(r[&4], 3);
    assert_eq!(r[&6], 5);
    assert!(!r.contains_key(&7));
    assert!(!r.contains_key(&3));
    assert_eq!(r[&15001], 1, "the other nation has its own list");

    let lobby = lobby();
    let mut a = make_clan(&lobby, "RankOne", 1, "RankClan");
    let db = lobby.db.lock().unwrap();
    let changed = clan_ranking::refresh(&db).unwrap();
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].position, 1);
    assert!(clan_ranking::refresh(&db).unwrap().is_empty());
    let packet = clan_ranking::packet(&changed);
    assert_eq!(&packet[..4], &[0x3c, 0x0c, 1, 0]);
    assert_eq!(packet.len(), 4 + 4);
    assert_eq!(clans::load(&db, "RankOne", 0).unwrap().ranking, 1);
    drop(db);
    a.clan = clans::Info::default();
}

#[test]
fn other_online_members_are_refreshed_on_join_expel_dissolve_and_disband() {
    let lobby = lobby();
    let mut a = make_clan(&lobby, "RefMain", 1, "RefMainClan");
    let mut b = make_clan(&lobby, "RefSub", 1, "RefSubClan");
    let mut mate = player(&lobby, "RefMate", 1, 80);
    mate.position.zone = 1;
    lobby
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO clan_members VALUES('RefMate',0,?1,4)",
            [b.clan.id],
        )
        .unwrap();
    synchronize(&lobby, "RefMate", &mut mate);
    assert_eq!(mate.clan.id, b.clan.id);
    let hub_alliance = |id: u16| lobby.social.lock().unwrap().players[&id].s.clan.alliance;
    let settle = |mate: &mut Session| {
        assert!(
            lobby
                .social
                .lock()
                .unwrap()
                .refresh
                .contains(&mate.player_id)
        );
        synchronize(&lobby, "RefMate", mate);
        assert!(
            !lobby
                .social
                .lock()
                .unwrap()
                .refresh
                .contains(&mate.player_id)
        );
    };

    invite(&lobby, &mut a, "RefMain", &mut b, "RefSub");
    settle(&mut mate);
    assert_eq!(mate.clan.alliance, a.clan.id);
    assert_eq!(hub_alliance(mate.player_id), a.clan.id);

    // Expel.
    let mut p = vec![0x3c, 0x20];
    p.extend(b.clan.id.to_le_bytes());
    clans::process(&lobby, "RefMain", &mut a, &p);
    settle(&mut mate);
    assert_eq!(mate.clan.alliance, 0);
    assert_eq!(hub_alliance(mate.player_id), 0);

    // Dissolve by the main clan leaving.
    invite(&lobby, &mut a, "RefMain", &mut b, "RefSub");
    settle(&mut mate);
    assert_eq!(mate.clan.alliance, a.clan.id);
    clans::process(&lobby, "RefMain", &mut a, &[0x3c, 0x1f]);
    settle(&mut mate);
    assert_eq!(mate.clan.alliance, 0);

    // The main clan disbanding dissolves the alliance for member clans too.
    synchronize(&lobby, "RefMain", &mut a);
    invite(&lobby, &mut a, "RefMain", &mut b, "RefSub");
    settle(&mut mate);
    clans::process(&lobby, "RefMain", &mut a, &[0x3c, 5]);
    assert_eq!(a.clan.id, 0, "main clan disbanded");
    settle(&mut mate);
    assert_eq!(mate.clan.alliance, 0);
    assert_eq!(hub_alliance(mate.player_id), 0);
}

#[test]
fn clan_ranking_changes_flag_online_members_for_refresh() {
    let lobby = lobby();
    let mut a = make_clan(&lobby, "RankFlag", 1, "RankFlagClan");
    lobby.social.lock().unwrap().refresh.clear();
    crate::np_ranks::tick(&lobby, chrono::Local::now().naive_local(), true).unwrap();
    assert!(lobby.social.lock().unwrap().refresh.contains(&a.player_id));
    synchronize(&lobby, "RankFlag", &mut a);
    assert_eq!(a.clan.ranking, 1);
    assert_eq!(
        lobby.social.lock().unwrap().players[&a.player_id]
            .s
            .clan
            .ranking,
        1
    );
}
