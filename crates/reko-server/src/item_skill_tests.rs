use super::*;
use crate::{combat, magic, social, starter};
use std::sync::Arc;
use tokio::{
    io::AsyncReadExt,
    net::{TcpListener, TcpStream},
};

struct Fixture {
    lobby: Lobby,
    session: Session,
    sock: TcpStream,
    client: TcpStream,
    peer: SocketAddr,
}

async fn fixture() -> Option<Fixture> {
    let (mut lobby, mut session) = crate::world_service_tests::setup()?;
    let game = reko_common::game_dir();
    lobby.skills = Some(skills::Catalog::load(&game).unwrap());
    lobby.monsters = Some(Arc::new(monsters::World::load(&game).unwrap()));
    session.position.x = 3250;
    session.position.z = 4000;
    session.skills.set_limits(5000, 10000);
    session.base_combat.hp = 5000;
    session.base_combat.mp = 10000;
    session.combat = session.base_combat;
    skills::save(&lobby.db.lock().unwrap(), "test", 0, &session.skills).unwrap();
    session.next_regen = skills::now_ms() + 60000;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (sock, peer) = listener.accept().await.unwrap();
    Some(Fixture {
        lobby,
        session,
        sock,
        client,
        peer,
    })
}

fn give(f: &mut Fixture, item: u32, count: u16) {
    let charged = f
        .lobby
        .combat
        .as_ref()
        .unwrap()
        .item(item)
        .is_some_and(|(base, _)| combat::integer(base, 10) == 255);
    let db = f.lobby.db.lock().unwrap();
    db.execute(
        "DELETE FROM character_inventory WHERE account='test' AND slot=0",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES('test',0,0,?1,?2,?3)",
        rusqlite::params![
            item,
            if charged { count } else { 1 },
            if charged { 1 } else { count }
        ],
    )
    .unwrap();
    f.session.inventory = starter::inventory(&db, "test", 0).unwrap();
}

fn uses(f: &Fixture) -> u16 {
    let bag = starter::inventory(&f.lobby.db.lock().unwrap(), "test", 0).unwrap();
    let item = bag[0];
    if item.id == 0 {
        return 0;
    }
    if f.lobby
        .combat
        .as_ref()
        .unwrap()
        .item(item.id)
        .is_some_and(|(base, _)| combat::integer(base, 10) == 255)
    {
        item.durability
    } else {
        item.count
    }
}

async fn drain(client: &mut TcpStream) -> Vec<Vec<u8>> {
    let mut result = Vec::new();
    loop {
        let mut h = [0; 4];
        if tokio::time::timeout(
            std::time::Duration::from_millis(30),
            client.read_exact(&mut h),
        )
        .await
        .is_err()
        {
            break;
        }
        let len = usize::from(u16::from_le_bytes([h[2], h[3]]));
        let mut p = vec![0; len + 2];
        client.read_exact(&mut p).await.unwrap();
        result.push(p[..len].to_vec());
    }
    result
}

const SELF: u16 = 0;

async fn cast(f: &mut Fixture, id: u32, target: u16, phase: u8) -> Vec<Vec<u8>> {
    let target = if target == SELF {
        f.session.player_id
    } else {
        target
    };
    let mut p = skills::effect(id, f.session.player_id);
    p[1] = phase;
    p[8..10].copy_from_slice(&target.to_le_bytes());
    if target == u16::MAX {
        let (x, z) = (f.session.position.x / 10, f.session.position.z / 10);
        p[10..12].copy_from_slice(&x.to_le_bytes());
        p[14..16].copy_from_slice(&z.to_le_bytes());
    }
    assert!(
        magic::handle(
            &mut f.sock,
            f.peer,
            &p,
            &f.lobby,
            Some("test"),
            Some(&mut f.session)
        )
        .await
    );
    drain(&mut f.client).await
}

fn failed(packets: &[Vec<u8>]) -> bool {
    packets.iter().any(|p| p.starts_with(&[0x31, 4]))
}

fn monster_hp(f: &Fixture, id: u16) -> u32 {
    let p = f.lobby.monsters.as_ref().unwrap().health(id, 21).unwrap();
    u32::from_le_bytes(p[8..12].try_into().unwrap())
}

#[test]
fn supported_item_skill_inventory_matches_the_original_rows() {
    let game = reko_common::game_dir();
    if !game.join("Data/Skill_Magic_Main_us.tbl").exists() {
        return;
    }
    let catalog = skills::Catalog::load(&game).unwrap();
    let flagged = |id: u32| catalog.spells[&id].item_use;
    // Thrown damage, area items, ground fireworks, enemy debuffs, scrolls.
    for id in [
        490021, 490022, 490028, 490032, 490033, 490043, 490057, 490058, 490077, 490083, 490024,
        490030, 490025, 490045, 490403, 491017, 490042, 490050, 500022, 500038, 500106, 480002,
        480003, 480009, 490211,
    ] {
        assert!(flagged(id), "{id} should have an item route");
        assert!(
            catalog.spells[&id].learned_by(108, 80, &[0; 9]),
            "{id} is usable by any class at level 80"
        );
    }
    assert!(
        flagged(490104) && flagged(490105) && flagged(490110),
        "siege shells with HP-damage or armor-wear direct types work like thrown items"
    );
    // Siege MP/HP/Nova shells (ambiguous signs), pet and guardian summons, size curses and monster rows
    // stay refused without charging.
    for id in [
        490101, 490107, 490044, 490099, 501011, 500117, 502001, 490100, 490401, 300139, 490088,
        // Prayer of Earth and Madness Scroll (L): owner decision.
        490029, 490404,
    ] {
        assert!(!flagged(id), "{id} has no supported route");
    }
    // Every learnable class skill still behaves as before (no item flag).
    assert!(
        catalog
            .spells
            .values()
            .filter(|s| s.skill_group != 0)
            .all(|s| !s.item_use)
    );
}

#[tokio::test]
async fn thrown_items_deal_raw_table_damage_to_monsters_and_pay_once() {
    let Some(mut f) = fixture().await else {
        return;
    };
    // Spell of Flame (first damage 500), Prayer of Hell Fire (900), Styx (3000).
    for (skill, item, damage) in [
        (490021, 389021000, 500),
        (490028, 389028000, 900),
        (490033, 389033000, 3000),
    ] {
        give(&mut f, item, 2);
        // Styx is an arrow item and needs a bow in hand (refreshed per cast).
        f.session.combat.weapon_kind = 70;
        let before = monster_hp(&f, 10000);
        let packets = cast(&mut f, skill, 10000, 3).await;
        assert!(!failed(&packets), "{skill} {packets:?}");
        assert_eq!(before - monster_hp(&f, 10000), damage, "{skill}");
        assert_eq!(uses(&f), 1, "{skill} pays exactly one item");
        assert!(
            packets
                .iter()
                .any(|p| p.starts_with(&[0x31, 3]) && p[12..14] == [1, 0])
        );
    }
}

#[tokio::test]
async fn thrown_items_without_the_item_or_a_valid_target_never_charge_or_damage() {
    let Some(mut f) = fixture().await else {
        return;
    };
    let before = monster_hp(&f, 10000);
    // No item in the bag.
    f.lobby
        .db
        .lock()
        .unwrap()
        .execute("DELETE FROM character_inventory", [])
        .unwrap();
    assert!(failed(&cast(&mut f, 490021, 10000, 3).await));
    assert_eq!(monster_hp(&f, 10000), before);
    // Item present but the target is out of range.
    give(&mut f, 389021000, 1);
    f.session.position.x = 100;
    assert!(failed(&cast(&mut f, 490021, 10000, 3).await));
    assert_eq!(monster_hp(&f, 10000), before);
    assert_eq!(uses(&f), 1);
    // A dead caster cannot throw items.
    f.session.position.x = 3250;
    f.session.skills.hp = 0;
    assert!(failed(&cast(&mut f, 490021, 10000, 3).await));
    assert_eq!(uses(&f), 1);
}

#[tokio::test]
async fn area_items_hit_every_monster_in_the_radius_and_spare_the_caster() {
    let Some(mut f) = fixture().await else {
        return;
    };
    // Prayer of Anger: moral 13, centered on the caster, 800 damage.
    give(&mut f, 389032000, 1);
    let (a, b) = (monster_hp(&f, 10000), monster_hp(&f, 10001));
    let hp = f.session.skills.hp;
    let packets = cast(&mut f, 490032, u16::MAX, 3).await;
    assert!(!failed(&packets), "{packets:?}");
    let hit = [a - monster_hp(&f, 10000), b - monster_hp(&f, 10001)];
    assert!(hit.contains(&800), "{hit:?}");
    assert!(hit.iter().all(|d| *d == 0 || *d == 800));
    assert_eq!(f.session.skills.hp, hp, "the caster is never hit");
    assert_eq!(uses(&f), 0);
}

#[tokio::test]
async fn enemy_debuff_items_slow_monsters_for_the_table_duration() {
    let Some(mut f) = fixture().await else {
        return;
    };
    // Net: type 4 speed curse (50 percent for 10 seconds), usable by any class.
    give(&mut f, 389025000, 1);
    let packets = cast(&mut f, 490025, 10000, 3).await;
    assert!(!failed(&packets), "{packets:?}");
    assert_eq!(
        f.lobby.monsters.as_ref().unwrap().slow_state(10000),
        (50, true)
    );
    assert_eq!(uses(&f), 0);
    // Without the item the monster is left alone and nothing is paid.
    assert!(failed(&cast(&mut f, 490025, 10001, 3).await));
    assert_eq!(
        f.lobby.monsters.as_ref().unwrap().slow_state(10001),
        (100, false)
    );
}

#[tokio::test]
async fn self_resurrection_scroll_restores_the_kept_share_once_and_empties_mana() {
    let Some(mut f) = fixture().await else {
        return;
    };
    // Resurrection Scroll (60): revive in place, 60 percent of the lost XP.
    give(&mut f, 800036000, 2);
    f.session.max_exp = crate::quest_rewards::maximum(80).unwrap();
    {
        let db = f.lobby.db.lock().unwrap();
        db.execute(
            "INSERT INTO character_quest_rewards VALUES('test',0,1000,300,0) ON CONFLICT(account,slot) DO UPDATE SET experience=1000",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO character_death_experience VALUES('test',0,10000)",
            [],
        )
        .unwrap();
    }
    f.session.rewards.experience = 1000;
    // Alive: refused, nothing paid.
    assert!(failed(&cast(&mut f, 480003, SELF, 3).await));
    assert_eq!(uses(&f), 2);
    f.session.skills.hp = 0;
    skills::save(&f.lobby.db.lock().unwrap(), "test", 0, &f.session.skills).unwrap();
    let packets = cast(&mut f, 480003, SELF, 3).await;
    assert!(!failed(&packets), "{packets:?}");
    assert!(packets.iter().any(|p| p.first() == Some(&0x12)));
    assert_eq!(f.session.skills.hp, f.session.skills.max_hp);
    assert_eq!(f.session.skills.mana, 0);
    assert_eq!(uses(&f), 1);
    {
        let db = f.lobby.db.lock().unwrap();
        assert_eq!(
            crate::quest_rewards::load(&db, "test", 0)
                .unwrap()
                .experience,
            7000
        );
        assert_eq!(crate::death::pending(&db, "test", 0).unwrap(), 0);
        assert_eq!(
            skills::load(&db, "test", 0).unwrap().hp,
            f.session.skills.hp
        );
    }
    // The loss is consumed: a replay while dead again refunds nothing and
    // keeps the scroll.
    f.session.skills.hp = 0;
    skills::save(&f.lobby.db.lock().unwrap(), "test", 0, &f.session.skills).unwrap();
    assert!(failed(&cast(&mut f, 480003, SELF, 3).await));
    assert_eq!(uses(&f), 1);
    assert_eq!(f.session.skills.hp, 0);
}

#[tokio::test]
async fn self_resurrection_scroll_failure_rolls_back_the_item_and_the_experience() {
    let Some(mut f) = fixture().await else {
        return;
    };
    give(&mut f, 800036000, 1);
    f.session.max_exp = crate::quest_rewards::maximum(80).unwrap();
    f.session.skills.hp = 0;
    {
        let db = f.lobby.db.lock().unwrap();
        skills::save(&db, "test", 0, &f.session.skills).unwrap();
        db.execute(
            "INSERT INTO character_death_experience VALUES('test',0,10000)",
            [],
        )
        .unwrap();
        db.execute_batch(
            "CREATE TRIGGER reject_revival BEFORE UPDATE ON character_skill_state BEGIN SELECT RAISE(ABORT,'fixture');END;",
        )
        .unwrap();
    }
    assert!(failed(&cast(&mut f, 480003, SELF, 3).await));
    assert_eq!(uses(&f), 1);
    assert_eq!(f.session.skills.hp, 0);
    assert_eq!(
        crate::death::pending(&f.lobby.db.lock().unwrap(), "test", 0).unwrap(),
        10000
    );
}

#[test]
fn call_party_and_teleport_friend_scrolls_move_members_and_pay_once() {
    let Some((mut lobby, mut s)) = crate::world_service_tests::setup() else {
        return;
    };
    lobby.skills = Some(skills::Catalog::load(&reko_common::game_dir()).unwrap());
    s.position.x = 1000;
    s.position.z = 1000;
    let near = social::tests::player(&lobby, "Near", 1, 80);
    let mut far = social::tests::player(&lobby, "Far", 1, 80);
    let mut other_zone = social::tests::player(&lobby, "Elsewhere", 1, 80);
    let mut dead = social::tests::player(&lobby, "Dead", 1, 80);
    far.position.x = 3000;
    far.position.z = 3000;
    other_zone.position.zone = 1;
    dead.skills.hp = 0;
    for (name, p) in [
        ("Far", &mut far),
        ("Elsewhere", &mut other_zone),
        ("Dead", &mut dead),
    ] {
        skills::save(&lobby.db.lock().unwrap(), name, 0, &p.skills).unwrap();
        social::synchronize(&lobby, name, p);
    }
    s.position.zone = near.position.zone;
    far.position.zone = s.position.zone;
    social::synchronize(&lobby, "test", &mut s);
    lobby.social.lock().unwrap().parties.insert(
        s.player_id,
        vec![
            s.player_id,
            near.player_id,
            far.player_id,
            other_zone.player_id,
            dead.player_id,
        ],
    );
    let spell_of = |id: u32| lobby.skills.as_ref().unwrap().spells[&id].clone();
    let call = spell_of(490050);
    assert_eq!((call.moral, call.item_use), (6, true));
    let bag = |item: u32, count: u16| {
        let db = lobby.db.lock().unwrap();
        db.execute("DELETE FROM character_inventory WHERE account='test'", [])
            .unwrap();
        db.execute(
            "INSERT INTO character_inventory(account,slot,inventory_slot,item_id,durability,count) VALUES('test',0,0,?1,1,?2)",
            rusqlite::params![item, count],
        )
        .unwrap();
    };
    // Without the scroll nothing moves.
    assert!(crate::mage_special::transport(&lobby, "test", &s, &call, u16::MAX).is_err());
    assert!(lobby.social.lock().unwrap().transfers.is_empty());
    bag(call.use_item, 2);
    crate::mage_special::transport(&lobby, "test", &s, &call, u16::MAX).unwrap();
    {
        let hub = lobby.social.lock().unwrap();
        // Members in this zone, alive and not already warping come to the caster.
        assert!(hub.transfers.contains_key(&near.player_id));
        assert!(hub.transfers.contains_key(&far.player_id));
        assert!(!hub.transfers.contains_key(&other_zone.player_id));
        assert!(!hub.transfers.contains_key(&dead.player_id));
        assert!(!hub.transfers.contains_key(&s.player_id));
    }
    let left = starter::inventory(&lobby.db.lock().unwrap(), "test", 0).unwrap()[0].count;
    assert_eq!(left, 1, "one scroll per use, not per member");
    // Scroll of Teleport Friend: any friendly player of this zone, never an enemy.
    let friend = spell_of(500038);
    assert_eq!((friend.moral, friend.item_use), (3, true));
    bag(friend.use_item, 1);
    let (_, destination) =
        crate::mage_special::transport(&lobby, "test", &s, &friend, near.player_id).unwrap();
    assert_eq!(destination, Some(near.position));
    assert!(
        crate::mage_special::transport(&lobby, "test", &s, &friend, s.player_id).is_err(),
        "cannot target yourself"
    );
    let enemy = social::tests::player(&lobby, "Enemy", 2, 80);
    let mut enemy = enemy;
    enemy.position = s.position;
    social::synchronize(&lobby, "Enemy", &mut enemy);
    bag(friend.use_item, 1);
    // Enemies are refused only where the zone makes them hostile; outside war
    // zones the 1453 rule (not hostile) lets any player be named.
    let hostile = {
        let hub = lobby.social.lock().unwrap();
        crate::pvp::is_hostile(&hub, &s, &hub.players[&enemy.player_id].s)
    };
    assert_eq!(
        crate::mage_special::transport(&lobby, "test", &s, &friend, enemy.player_id).is_ok(),
        !hostile
    );
}

#[tokio::test]
async fn bifrost_chamber_scrolls_warp_to_their_boss_chamber_only_inside_bifrost() {
    let Some(mut f) = fixture().await else {
        return;
    };
    for (i, (skill, x, z)) in crate::mage_special::BIFROST_CHAMBERS.iter().enumerate() {
        let item = 389175000 + 1000 * i as u32;
        assert_eq!(
            f.lobby.skills.as_ref().unwrap().spells[skill].use_item,
            item
        );
        assert!(f.lobby.skills.as_ref().unwrap().spells[skill].item_use);
        give(&mut f, item, 2);
        // Outside Bifrost: refused, not consumed, not moved.
        f.session.position.zone = 21;
        let before = f.session.position;
        assert!(failed(&cast(&mut f, *skill, SELF, 3).await), "{skill}");
        assert_eq!((uses(&f), f.session.position), (2, before));
        // Inside Bifrost: warps within the zone and consumes exactly one scroll.
        f.session.position.zone = 31;
        f.session.skills.cooldowns.clear();
        let packets = cast(&mut f, *skill, SELF, 3).await;
        assert!(!failed(&packets), "{skill}: {packets:?}");
        assert!(
            packets.iter().any(|p| p.first() == Some(&0x1e)),
            "{packets:?}"
        );
        assert_eq!(
            (
                f.session.position.zone,
                f.session.position.x,
                f.session.position.z
            ),
            (31, *x, *z)
        );
        assert_eq!(uses(&f), 1, "{skill} consumes one scroll");
        let saved = crate::movement::load(&f.lobby.db.lock().unwrap(), "test", 0).unwrap();
        assert_eq!((saved.zone, saved.x, saved.z), (31, *x, *z));
        // The 30 second recast is respected: the second scroll stays.
        assert!(
            failed(&cast(&mut f, *skill, SELF, 3).await),
            "{skill} recast"
        );
        assert_eq!(uses(&f), 1);
    }
}

#[tokio::test]
async fn abyss_eye_grants_timed_detection_once_per_item_and_rejects_overlap() {
    let Some(mut f) = fixture().await else {
        return;
    };
    give(&mut f, 379112000, 2);
    let packets = cast(&mut f, 490211, SELF, 3).await;
    assert!(!failed(&packets), "{packets:?}");
    assert!(packets.iter().any(|p| p.starts_with(&[0x42, 1])));
    let buff = f.session.skills.buffs[&92];
    assert_eq!(buff.skill, 490211);
    assert!(buff.until > skills::now_ms() + 20_000);
    assert_eq!(uses(&f), 1);
    // Already active: refused without paying the second item.
    assert!(failed(&cast(&mut f, 490211, SELF, 3).await));
    assert_eq!(uses(&f), 1);
}

#[tokio::test]
async fn fireworks_consume_one_item_on_a_ground_target_and_reject_unit_targets() {
    let Some(mut f) = fixture().await else {
        return;
    };
    give(&mut f, 379200000, 2);
    assert!(failed(&cast(&mut f, 490403, 10000, 3).await));
    assert_eq!(uses(&f), 2);
    let packets = cast(&mut f, 490403, u16::MAX, 3).await;
    assert!(!failed(&packets), "{packets:?}");
    assert_eq!(uses(&f), 1);
}

#[tokio::test]
async fn laying_on_of_hands_heals_a_friendly_player_from_the_item() {
    let Some(mut f) = fixture().await else {
        return;
    };
    let mut ally = social::tests::player(&f.lobby, "Patient", 1, 80);
    ally.position = f.session.position;
    ally.base_combat.hp = 5000;
    ally.combat = ally.base_combat;
    ally.skills.set_limits(5000, 100);
    ally.skills.hp = 100;
    skills::save(&f.lobby.db.lock().unwrap(), "Patient", 0, &ally.skills).unwrap();
    social::synchronize(&f.lobby, "Patient", &mut ally);
    social::synchronize(&f.lobby, "test", &mut f.session);
    give(&mut f, 389030000, 1);
    let packets = cast(&mut f, 490030, ally.player_id, 3).await;
    assert!(!failed(&packets), "{packets:?}");
    let healed = skills::load(&f.lobby.db.lock().unwrap(), "Patient", 0).unwrap();
    assert_eq!(healed.hp, healed.max_hp);
    assert_eq!(uses(&f), 0);
    // No second item: refused, the patient is unchanged.
    assert!(failed(&cast(&mut f, 490030, ally.player_id, 3).await));
}

#[tokio::test]
async fn single_target_items_on_a_dead_enemy_player_keep_the_item() {
    let Some(mut f) = fixture().await else {
        return;
    };
    // Arena fighting pit: enemy players are hostile there.
    f.session.position.zone = 48;
    f.session.position.x = 1900;
    f.session.position.z = 1900;
    let mut enemy = social::tests::player(&f.lobby, "Corpse", 2, 80);
    enemy.position = f.session.position;
    enemy.skills.hp = 0;
    skills::save(&f.lobby.db.lock().unwrap(), "Corpse", 0, &enemy.skills).unwrap();
    social::synchronize(&f.lobby, "Corpse", &mut enemy);
    social::synchronize(&f.lobby, "test", &mut f.session);
    // Styx (mana damage), Spell of Flame (thrown damage) and Net (curse).
    for (skill, item) in [
        (490033, 389033000),
        (490021, 389021000),
        (490025, 389025000),
    ] {
        give(&mut f, item, 1);
        f.session.combat.weapon_kind = 70;
        assert!(
            failed(&cast(&mut f, skill, enemy.player_id, 3).await),
            "{skill}"
        );
        assert_eq!(uses(&f), 1, "{skill} keeps the item");
    }
}
