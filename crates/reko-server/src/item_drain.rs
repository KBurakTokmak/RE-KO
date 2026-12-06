//! Equipment HP drain, MP drain and MP damage on dealt hits (ITEM-02).
//!
//! Known 1453 behavior sums the item-table HPDrain/MPDamage/MPDrain percents
//! of every equipped item (client Item_Ext columns 26..28) and applies them to
//! the damage of each physical hit: basic attacks, physical skills and
//! archery. The attacker regains HP and MP, capped at the maxima, and MP
//! damage burns a player target's MP. Owner extension: direct-damage staff
//! (magic) skills drain too. Monsters have no MP to burn.
use crate::{combat, lobby::Lobby, pvp, skills, starter, world_entry::Session};
use std::net::SocketAddr;
use tokio::net::TcpStream;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Drain {
    pub hp: u32,
    pub mp_damage: u32,
    pub mp: u32,
}

pub(crate) fn totals(catalog: &combat::Catalog, gear: &[starter::Item; 14]) -> Drain {
    let mut drain = Drain::default();
    for item in gear.iter().filter(|item| item.id != 0) {
        if let Some((_, Some(extension))) = catalog.item(item.id) {
            let value = |column| combat::integer(extension, column).max(0) as u32;
            drain.hp += value(25);
            drain.mp_damage += value(26);
            drain.mp += value(27);
        }
    }
    drain
}

fn share(damage: u32, percent: u32) -> u16 {
    (u64::from(damage) * u64::from(percent) / 100).min(u64::from(u16::MAX)) as u16
}

/// Attacker side: HP/MP regained from `damage`, saved with the skills state.
/// Returns whether HP and MP changed. A dead attacker regains nothing.
pub(crate) fn recover(
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
    drain: Drain,
    damage: u32,
) -> rusqlite::Result<(bool, bool)> {
    let (hp, mp) = (share(damage, drain.hp), share(damage, drain.mp));
    if hp == 0 && mp == 0 {
        return Ok((false, false));
    }
    let db = lobby.db.lock().unwrap();
    let tx = db.unchecked_transaction()?;
    let mut state = skills::load(&tx, account, s.character.slot)?;
    if state.hp == 0 {
        return Ok((false, false));
    }
    let before = (state.hp, state.mana);
    state.hp = state.hp.saturating_add(hp).min(state.max_hp);
    state.mana = state.mana.saturating_add(mp).min(state.max_mana);
    if (state.hp, state.mana) == before {
        return Ok((false, false));
    }
    skills::save_in(&tx, account, s.character.slot, &state)?;
    tx.commit()?;
    s.skills = state;
    Ok((s.skills.hp != before.0, s.skills.mana != before.1))
}

/// Player target side: MP burned by the attacker's MP-damage items.
pub(crate) fn burn(lobby: &Lobby, target: u16, percent: u32, damage: u32) -> rusqlite::Result<()> {
    let amount = share(damage, percent);
    if amount == 0 {
        return Ok(());
    }
    let db = lobby.db.lock().unwrap();
    let mut hub = lobby.social.lock().unwrap();
    let Some((account, slot)) = hub
        .players
        .get(&target)
        .map(|p| (p.account.clone(), p.s.character.slot))
    else {
        return Ok(());
    };
    let tx = db.unchecked_transaction()?;
    let mut state = skills::load(&tx, &account, slot)?;
    if state.hp == 0 || state.mana == 0 {
        return Ok(());
    }
    state.mana = state.mana.saturating_sub(amount);
    skills::save_in(&tx, &account, slot, &state)?;
    tx.commit()?;
    if let Some(p) = hub.players.get_mut(&target) {
        p.s.skills.mana = state.mana;
    }
    hub.skill_refresh.insert(target);
    hub.send(target, state.mana_packet());
    Ok(())
}

/// Applies equipment drains for hits the player just dealt.
pub(crate) async fn apply(
    sock: &mut TcpStream,
    peer: SocketAddr,
    lobby: &Lobby,
    account: &str,
    s: &mut Session,
    hits: &[(u16, u32)],
) {
    let Some(catalog) = lobby.combat.as_ref() else {
        return;
    };
    let drain = totals(catalog, &s.equipment);
    let dealt: u32 = hits.iter().map(|(_, d)| *d).sum();
    if drain == Drain::default() || dealt == 0 {
        return;
    }
    let before = s.skills.hp;
    match recover(lobby, account, s, drain, dealt) {
        Ok((hp, mp)) => {
            if hp {
                let gained = s.skills.hp.saturating_sub(before).min(32767) as i16;
                let packet = s.skills.hp_packet(gained);
                super::send_response(sock, peer, &None, &packet, "ITEM_HP_DRAIN").await;
            }
            if mp {
                super::send_response(sock, peer, &None, &s.skills.mana_packet(), "ITEM_MP_DRAIN")
                    .await;
            }
        }
        Err(error) => tracing::error!(%peer, %error, "item drain could not be saved"),
    }
    if drain.mp_damage > 0 {
        for &(target, damage) in hits {
            if pvp::is_player_id(target)
                && damage > 0
                && let Err(error) = burn(lobby, target, drain.mp_damage, damage)
            {
                tracing::error!(%peer, %error, "item MP damage could not be saved");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::starter::Item;
    use tokio::net::{TcpListener, TcpStream};

    fn item(id: u32) -> Item {
        Item {
            flag: 0,
            id,
            durability: 100,
            count: 1,
        }
    }

    #[tokio::test]
    async fn equipped_drains_recover_capped_hp_mp_and_burn_only_player_mp() {
        let Some((lobby, mut s)) = crate::world_service_tests::setup() else {
            return;
        };
        let catalog = lobby.combat.as_ref().unwrap();
        // 1453 item table: Short Blade(+1) HPDrain 10, Dagger(+1) MPDamage 8,
        // the other Dagger(+1) MPDrain 10; the client extension columns agree.
        let mut gear = [Item::default(); 14];
        assert_eq!(totals(catalog, &gear), Drain::default());
        gear[6] = item(120110191);
        gear[8] = item(110110211);
        gear[12] = item(110110201);
        assert_eq!(
            totals(catalog, &gear),
            Drain {
                hp: 10,
                mp_damage: 8,
                mp: 10
            }
        );
        s.equipment = gear;
        s.skills.hp = 100;
        s.skills.mana = 50;
        skills::save(&lobby.db.lock().unwrap(), "test", 0, &s.skills).unwrap();
        let mut victim = crate::social::tests::player(&lobby, "drained", 2, 60);
        victim.skills.mana = 300;
        skills::save(&lobby.db.lock().unwrap(), "drained", 0, &victim.skills).unwrap();
        crate::social::synchronize(&lobby, "drained", &mut victim);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut socket, peer) = listener.accept().await.unwrap();
        // A monster hit (400) and a player hit (500): 10% of 900 each way.
        apply(
            &mut socket,
            peer,
            &lobby,
            "test",
            &mut s,
            &[(20000, 400), (victim.player_id, 500)],
        )
        .await;
        assert_eq!((s.skills.hp, s.skills.mana), (190, 140));
        let saved = skills::load(&lobby.db.lock().unwrap(), "test", 0).unwrap();
        assert_eq!((saved.hp, saved.mana), (190, 140));
        assert_eq!(
            skills::load(&lobby.db.lock().unwrap(), "drained", 0)
                .unwrap()
                .mana,
            300 - 40
        );
        // Recovery stops at the maxima; missed hits drain nothing.
        apply(&mut socket, peer, &lobby, "test", &mut s, &[(20000, 60000)]).await;
        assert_eq!(
            (s.skills.hp, s.skills.mana),
            (s.skills.max_hp, s.skills.max_mana)
        );
        s.skills.hp = 10;
        skills::save(&lobby.db.lock().unwrap(), "test", 0, &s.skills).unwrap();
        apply(&mut socket, peer, &lobby, "test", &mut s, &[(20000, 0)]).await;
        assert_eq!(s.skills.hp, 10);
        // A dead attacker regains nothing.
        s.skills.hp = 0;
        skills::save(&lobby.db.lock().unwrap(), "test", 0, &s.skills).unwrap();
        apply(&mut socket, peer, &lobby, "test", &mut s, &[(20000, 500)]).await;
        assert_eq!(
            skills::load(&lobby.db.lock().unwrap(), "test", 0)
                .unwrap()
                .hp,
            0
        );
    }

    #[test]
    fn shares_round_down_and_cap() {
        assert_eq!(share(99, 10), 9);
        assert_eq!(share(0, 75), 0);
        assert_eq!(share(u32::MAX, 100), u16::MAX);
    }
}
