use crate::{admin, bans, chat, lobby::Lobby, social::Hub, world_entry::Session};
use std::time::{Duration, Instant};

const MAX_MUTE_MINUTES: u64 = 60;
const PLAYERS_PER_PAGE: usize = 5;

pub(crate) fn notice(text: &[u8]) -> Vec<u8> {
    chat::packet(7, 0, u16::MAX, "", text)
}

/// Server announcement: `WIZ_CHAT` type 8 (`WAR_SYSTEM_CHAT`), which the
/// client draws in bold at the top of the screen instead of the chat log.
/// Known 1453 server behavior wraps the text as `#### NOTICE : %s ####`
/// (`IDP_ANNOUNCEMENT`) for event announcements and GM announcements.
pub(crate) fn announcement(text: &[u8]) -> Vec<u8> {
    chat::packet(8, 0, u16::MAX, "", &wrapped(text))
}

/// The wrapped announcement text as a type-7 chat-log line: the 1453 server
/// sends it beside some type-8 announcements (war keeper kills, Nereid status).
pub(crate) fn announcement_log(text: &[u8]) -> Vec<u8> {
    chat::packet(7, 0, u16::MAX, "", &wrapped(text))
}

fn wrapped(text: &[u8]) -> Vec<u8> {
    let mut message = b"#### NOTICE : ".to_vec();
    message.extend_from_slice(&text[..text.len().min(220)]);
    message.extend_from_slice(b" ####");
    message
}

pub(crate) fn is_muted(hub: &mut Hub, account: &str) -> bool {
    let account = account.to_ascii_lowercase();
    let Some(until) = hub.chat_mutes.get(&account) else {
        return false;
    };
    if Instant::now() < *until {
        return true;
    }
    hub.chat_mutes.remove(&account);
    false
}

pub(crate) fn command(
    lobby: &Lobby,
    account: &str,
    actor: &Session,
    text: &[u8],
) -> Option<Vec<u8>> {
    // The chat parser trims neither whitespace nor encoding. Command names are ASCII,
    // and announcements preserve the client's raw text bytes.
    let mut words = text.splitn(3, |b| *b == b' ');
    let prefix = words.next()?;
    if !prefix.eq_ignore_ascii_case(b"op") && !prefix.eq_ignore_ascii_case(b"/op") {
        return None;
    }
    if !admin::is_admin(&lobby.db.lock().unwrap(), account, actor.character.slot).unwrap_or(false) {
        return Some(notice(
            b"Operator commands require an administrator character.",
        ));
    }
    let command = words.next().unwrap_or_default();
    let args = words.next().unwrap_or_default().trim_ascii();
    if command.eq_ignore_ascii_case(b"weather") {
        return Some(notice(
            lobby
                .sky
                .lock()
                .unwrap()
                .set_weather(args, &chrono::Local::now()),
        ));
    }
    if command.eq_ignore_ascii_case(b"rate") {
        return Some(notice(&rate(lobby, actor, args)));
    }
    if command.eq_ignore_ascii_case(b"bots") || command.eq_ignore_ascii_case(b"bot") {
        return Some(notice(&bot_counts(lobby, actor, args)));
    }
    if command.eq_ignore_ascii_case(b"invade") {
        return Some(notice(&invade(lobby, args)));
    }
    if command.eq_ignore_ascii_case(b"pvp") {
        let text = String::from_utf8_lossy(args);
        let reply = crate::event_runtime::pvp_command(lobby, &text);
        tracing::info!(operator=%actor.character.name, command=%text, %reply, "operator bot PvP switch");
        return Some(notice(reply.as_bytes()));
    }
    if command.eq_ignore_ascii_case(b"event") {
        let text: String = args.iter().map(|b| char::from(*b)).collect();
        let lines = crate::event_runtime::command(lobby, &text);
        tracing::info!(operator=%actor.character.name, command=%text, ?lines, "operator event command");
        let mut hub = lobby.social.lock().unwrap();
        let (last, rest) = lines.split_last()?;
        for line in rest {
            hub.send(actor.player_id, notice(line.as_bytes()));
        }
        return Some(notice(last.as_bytes()));
    }
    if command.eq_ignore_ascii_case(b"king") {
        let text: String = args.iter().map(|b| char::from(*b)).collect();
        let lines = crate::king::command(lobby, &text);
        tracing::info!(operator=%actor.character.name, command=%text, "operator king command");
        let mut hub = lobby.social.lock().unwrap();
        let (last, rest) = lines.split_last()?;
        for line in rest {
            hub.send(actor.player_id, notice(line.as_bytes()));
        }
        return Some(notice(last.as_bytes()));
    }
    if command.eq_ignore_ascii_case(b"ban") {
        return Some(notice(&ban(lobby, account, actor, args)));
    }
    if command.eq_ignore_ascii_case(b"unban") {
        return Some(notice(&unban(lobby, actor, args)));
    }
    if command.eq_ignore_ascii_case(b"bans") {
        let lines = bans(lobby, args);
        let mut hub = lobby.social.lock().unwrap();
        let (last, rest) = lines.split_last()?;
        for line in rest {
            hub.send(actor.player_id, notice(line));
        }
        return Some(notice(last));
    }
    let mut hub = lobby.social.lock().unwrap();
    if command.eq_ignore_ascii_case(b"players") {
        return Some(players(&hub, args));
    }
    if command.eq_ignore_ascii_case(b"kick") {
        let Ok(name) = std::str::from_utf8(args) else {
            return Some(usage());
        };
        if name.is_empty() || name.contains(' ') {
            return Some(usage());
        }
        let Some(id) = hub.named(name) else {
            return Some(notice(b"That character is not online."));
        };
        if id == actor.player_id {
            return Some(notice(b"Use the game menu to log out of your own session."));
        }
        let name = hub.players[&id].s.character.name.clone();
        match hub.request_disconnect(id) {
            Ok(true) => {}
            Ok(false) => return Some(notice(b"That session is unavailable for disconnect.")),
            Err(error) => {
                tracing::warn!(%error, target=%name, "operator disconnect failed");
                return Some(notice(b"The server could not disconnect that session."));
            }
        }
        tracing::info!(operator=%actor.character.name, target=%name, "operator requested disconnect");
        return Some(notice(
            format!("Disconnect requested for {name}.").as_bytes(),
        ));
    }
    if command.eq_ignore_ascii_case(b"announce") && !args.is_empty() {
        let recipients: Vec<_> = hub
            .players
            .iter()
            .filter(|(id, player)| {
                **id != actor.player_id && player.s.entered && !player.s.zone_loading
            })
            .map(|(&id, _)| id)
            .collect();
        let packet = announcement(args);
        hub.send_many(&recipients, &packet);
        tracing::info!(operator=%actor.character.name, recipients=recipients.len() + 1, "operator announcement");
        return Some(packet);
    }
    let mute = command.eq_ignore_ascii_case(b"mute");
    if !mute && !command.eq_ignore_ascii_case(b"unmute") {
        return Some(usage());
    }
    let mut args = args.split(|b| *b == b' ').filter(|part| !part.is_empty());
    let Some(name) = args.next().and_then(|name| std::str::from_utf8(name).ok()) else {
        return Some(usage());
    };
    let minutes = if mute {
        let duration = args
            .next()
            .and_then(|number| std::str::from_utf8(number).ok())
            .and_then(|number| number.parse::<u64>().ok())
            .filter(|n| (1..=MAX_MUTE_MINUTES).contains(n));
        let Some(minutes) = duration else {
            return Some(usage());
        };
        Some(minutes)
    } else {
        None
    };
    if args.next().is_some() {
        return Some(usage());
    }
    let Some(target) = hub.named(name) else {
        return Some(notice(b"That character is not online."));
    };
    let player = &hub.players[&target];
    let target_account = player.account.to_ascii_lowercase();
    let name = player.s.character.name.clone();
    let now = Instant::now();
    hub.chat_mutes.retain(|_, until| now < *until);
    let reply = if let Some(minutes) = minutes {
        hub.chat_mutes
            .insert(target_account, now + Duration::from_secs(minutes * 60));
        hub.send(
            target,
            notice(format!("Your chat is muted for {minutes} minute(s).").as_bytes()),
        );
        format!("Muted {name} for {minutes} minute(s).")
    } else {
        if hub.chat_mutes.remove(&target_account).is_none() {
            return Some(notice(b"That account is not muted."));
        }
        hub.send(target, notice(b"Your chat mute was removed."));
        format!("Unmuted {name}.")
    };
    tracing::info!(operator=%actor.character.name, target=%name, ?minutes, "operator chat moderation");
    Some(notice(reply.as_bytes()))
}

const RATE_USAGE: &[u8] = b"Use op rate, or op rate exp|np|coin|all <1-10>.";

/// `op rate [exp|np|coin|all <multiplier>]`: show or persist the server-wide
/// monster experience, national point and Noah multipliers (default 1x).
fn rate(lobby: &Lobby, actor: &Session, args: &[u8]) -> Vec<u8> {
    let Ok(text) = std::str::from_utf8(args) else {
        return RATE_USAGE.to_vec();
    };
    let mut words = text.split_ascii_whitespace();
    let Some(kind) = words.next() else {
        let r = *lobby.rates.lock().unwrap();
        return format!(
            "Rates: exp {}, np {}, coin {}.",
            crate::rates::describe(r.exp),
            crate::rates::describe(r.np),
            crate::rates::describe(r.coin)
        )
        .into_bytes();
    };
    let kind = kind.to_ascii_lowercase();
    let value = words.next().and_then(crate::rates::parse_multiplier);
    let (Some(percent), None) = (value, words.next()) else {
        return RATE_USAGE.to_vec();
    };
    let kinds: &[&str] = match kind.as_str() {
        "exp" => &["exp"],
        "np" => &["np"],
        "coin" | "noah" => &["coin"],
        "all" => &["exp", "np", "coin"],
        _ => return RATE_USAGE.to_vec(),
    };
    {
        // Persist first so a failed write leaves the live rates unchanged.
        let mut db = lobby.db.lock().unwrap();
        let result = db.transaction().and_then(|tx| {
            for k in kinds {
                crate::rates::save(&tx, k, percent)?;
            }
            tx.commit()
        });
        if let Err(error) = result {
            tracing::error!(%error, "operator rate save failed");
            return b"The rate could not be saved.".to_vec();
        }
        // Keep writers in commit order through publication. Readers copy
        // rates and release that guard before requesting the database.
        let mut r = lobby.rates.lock().unwrap();
        for k in kinds {
            match *k {
                "exp" => r.exp = percent,
                "np" => r.np = percent,
                _ => r.coin = percent,
            }
        }
    }
    tracing::info!(operator=%actor.character.name, kind=%kind, percent, "operator rate changed");
    format!("Rate {kind} set to {}.", crate::rates::describe(percent)).into_bytes()
}

const BOTS_USAGE: &[u8] =
    b"Use op bots, op bots merchant <count>, op bots hunter <count>, op bots natural <count> (0 removes them) or op bots natural reset (deletes every natural bot's progress).";

/// `op bots [merchant|hunter|natural <count>]`: show or persist the head count
/// of the three independent populations: merchant bots (stalls appear or close
/// at once), seeded hunting bots (they log in, or walk to town and log out,
/// over the next minutes) and natural bots (real-progression characters; a
/// lower count only stops the newest from logging in). `op bots natural reset`
/// wipes every natural bot and the clans they formed; the hunting loop does it
/// on its next tick and the stored count then makes new level-1 characters.
pub(crate) fn bot_counts(lobby: &Lobby, actor: &Session, args: &[u8]) -> Vec<u8> {
    use crate::bots::Kind;
    let Ok(text) = std::str::from_utf8(args) else {
        return BOTS_USAGE.to_vec();
    };
    let mut words = text.split_ascii_whitespace();
    let Some(kind) = words.next() else {
        let merchants = lobby.social.lock().unwrap().bots.len();
        let (merchant_max, merchant_set) = match lobby.merchant_bots.as_ref() {
            Some(market) => (
                crate::merchant_bot::capacity(market),
                crate::bots::load_count(&lobby.db.lock().unwrap(), Kind::Merchant).unwrap_or(0),
            ),
            None => (0, 0),
        };
        let (hunters, naturals) = {
            let hub = lobby.social.lock().unwrap();
            let naturals = hub
                .hunters
                .keys()
                .filter(|&&id| id >= crate::bots::NATURAL_FIRST)
                .count();
            (hub.hunters.len() - naturals, naturals)
        };
        let (hunter_max, hunter_set, natural_max, natural_set) = match lobby.hunt_bots.as_ref() {
            Some(config) => (
                config.full_count(),
                config.wanted(),
                crate::bots::NATURAL_WANTED_MAX,
                config.natural_wanted(),
            ),
            None => (0, 0, 0, 0),
        };
        return format!(
            "Bots: merchant {merchants} standing, set {merchant_set} of {merchant_max}; hunter {hunters} online, set {hunter_set} of {hunter_max}; natural {naturals} online, set {natural_set} of {natural_max}."
        )
        .into_bytes();
    };
    let kind = match kind.to_ascii_lowercase().as_str() {
        "merchant" | "merchants" | "trader" | "traders" => Kind::Merchant,
        "hunter" | "hunters" | "grinder" | "grinders" => Kind::Hunter,
        "natural" | "naturals" | "player" | "players" | "real" => Kind::Natural,
        _ => return BOTS_USAGE.to_vec(),
    };
    let rest: Vec<&str> = words.collect();
    if matches!(kind, Kind::Natural) && rest.len() == 1 && rest[0].eq_ignore_ascii_case("reset") {
        let Some(config) = lobby.hunt_bots.as_ref() else {
            return b"The natural bots are not available on this server.".to_vec();
        };
        let saved: i64 = lobby
            .db
            .lock()
            .unwrap()
            .query_row("SELECT count(*) FROM natural_bots", [], |row| row.get(0))
            .unwrap_or(0);
        let online = lobby
            .social
            .lock()
            .unwrap()
            .hunters
            .keys()
            .filter(|&&id| id >= crate::bots::NATURAL_FIRST)
            .count();
        let total = usize::try_from(saved).unwrap_or(0).max(online);
        config.request_natural_reset();
        tracing::info!(operator=%actor.character.name, total, "operator natural bot reset requested");
        return format!(
            "Natural bot reset requested: {total} character(s) and their clans will be removed within a few seconds; new level-1 characters are then made up to the count ({}).",
            config.natural_wanted()
        )
        .into_bytes();
    }
    let mut words = rest.into_iter();
    let (Some(Ok(count)), None) = (words.next().map(str::parse::<usize>), words.next()) else {
        return BOTS_USAGE.to_vec();
    };
    let max = match kind {
        Kind::Merchant => lobby
            .merchant_bots
            .as_ref()
            .map(crate::merchant_bot::capacity),
        Kind::Hunter => lobby.hunt_bots.as_ref().map(|config| config.full_count()),
        Kind::Natural => lobby
            .hunt_bots
            .as_ref()
            .map(|_| crate::bots::NATURAL_WANTED_MAX),
    };
    let Some(max) = max else {
        return format!("The {} bots are not available on this server.", kind.key()).into_bytes();
    };
    if matches!(kind, Kind::Natural) && lobby.starters.is_none() {
        // A natural bot starts with the starter kit: without the catalog no
        // character can be made, so nothing is promised or saved.
        return b"Natural bots cannot be made: the starter item catalog is missing on this server."
            .to_vec();
    }
    let count = count.min(max);
    let db = lobby.db.lock().unwrap();
    // Persist first so a failed write leaves the bots unchanged.
    if let Err(error) = crate::bots::save_count(&db, kind, count) {
        tracing::error!(%error, "bot count save failed");
        return b"The bot count could not be saved.".to_vec();
    }
    let reply = match kind {
        Kind::Merchant => {
            let (Some(market), Some(catalog)) =
                (lobby.merchant_bots.as_ref(), lobby.combat.as_ref())
            else {
                return b"The merchant bots are not available on this server.".to_vec();
            };
            let mut hub = lobby.social.lock().unwrap();
            match crate::merchant_bot::resize(
                &mut hub,
                &db,
                market,
                catalog,
                count,
                crate::skills::now_ms(),
                crate::merchant_bot::seed_now(),
            ) {
                Ok(standing) => {
                    format!("Merchant bots set to {count} (max {max}); {standing} standing.")
                }
                Err(error) => {
                    tracing::error!(%error, "merchant bots could not be resized");
                    format!("Merchant bots set to {count}, but some could not appear: {error}.")
                }
            }
        }
        Kind::Hunter => {
            drop(db);
            if let Some(config) = lobby.hunt_bots.as_ref() {
                config.set_wanted(count);
            }
            format!(
                "Hunting bots set to {count} (max {max}); they log in, or walk to town and log out, over the next minutes."
            )
        }
        Kind::Natural => {
            drop(db);
            if let Some(config) = lobby.hunt_bots.as_ref() {
                config.set_natural_wanted(count);
            }
            format!(
                "Natural bots set to {count} (max {max}); this many natural bots stay online (level-1 characters are made for Moradon, higher accounts rest and return), each playing about 16 hours a day and standing as a merchant for the rest."
            )
        }
    };
    tracing::info!(operator=%actor.character.name, kind=kind.key(), count, "operator bot count changed");
    reply.into_bytes()
}

fn usage() -> Vec<u8> {
    notice(b"Use op players [page], op rate [exp|np|coin|all <1-10>], op bots [merchant|hunter|natural <count>|natural reset], op kick <character>, op announce <message>, op mute <character> <1-60 minutes>, op unmute <character>, op ban <character|@account> [30m|12h|7d|perm] [reason], op unban <character|@account>, op bans [page], op weather clear|rain|snow <0-100>, op pvp [on|off], op event list|status|start|stop|advance|result, or op king status|start|advance|stop|crown|dethrone|fund.")
}

const BAN_USAGE: &[u8] = b"Use op ban <character|@account> [30m|12h|7d|perm] [reason], op unban <character|@account>, or op bans [page].";

/// Resolves `@account` or a character name (online or offline) to its account.
fn ban_target(db: &rusqlite::Connection, target: &str) -> rusqlite::Result<Option<String>> {
    match target.strip_prefix('@') {
        Some(account) => bans::account(db, account),
        None => bans::character_account(db, target),
    }
}

fn valid_target(target: &str) -> bool {
    let name = target.strip_prefix('@').unwrap_or(target);
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// `op ban <character|@account> [duration] [reason]`: persist an account ban,
/// then disconnect the account's online character.
fn ban(lobby: &Lobby, actor_account: &str, actor: &Session, args: &[u8]) -> Vec<u8> {
    let mut parts = args.splitn(2, |b| *b == b' ');
    let Some(target) = parts
        .next()
        .and_then(|target| std::str::from_utf8(target).ok())
        .filter(|target| valid_target(target))
    else {
        return BAN_USAGE.to_vec();
    };
    let mut rest = parts.next().unwrap_or_default().trim_ascii();
    let mut seconds = None;
    let first = rest.split(|b| *b == b' ').next().unwrap_or_default();
    if let Some(parsed) = std::str::from_utf8(first).ok().and_then(bans::duration) {
        seconds = parsed;
        rest = rest[first.len()..].trim_ascii();
    }
    let mut reason = String::from_utf8_lossy(rest).into_owned();
    if reason.len() > bans::MAX_REASON {
        let mut end = bans::MAX_REASON;
        while !reason.is_char_boundary(end) {
            end -= 1;
        }
        reason.truncate(end);
    }
    let now = bans::now();
    let until = seconds.map(|seconds| now + seconds);
    let account = {
        let db = lobby.db.lock().unwrap();
        let result = ban_target(&db, target).and_then(|account| {
            let Some(account) = account else {
                return Ok(Err(&b"No character or account has that name."[..]));
            };
            if account.eq_ignore_ascii_case(actor_account) {
                return Ok(Err(&b"You cannot ban your own account."[..]));
            }
            if bans::has_admin(&db, &account)? {
                return Ok(Err(&b"Administrator accounts cannot be banned."[..]));
            }
            bans::ban(&db, &account, until, &reason, &actor.character.name)?;
            Ok(Ok(account))
        });
        match result {
            Ok(Ok(account)) => account,
            Ok(Err(message)) => return message.to_vec(),
            Err(error) => {
                tracing::error!(%error, %target, "account ban failed");
                return b"The server could not save that ban.".to_vec();
            }
        }
    };
    // The ban is saved; now close any game connection of that account.
    let mut hub = lobby.social.lock().unwrap();
    let online: Vec<u16> = hub
        .players
        .iter()
        .filter(|(_, player)| player.account.eq_ignore_ascii_case(&account))
        .map(|(&id, _)| id)
        .collect();
    let mut disconnected = 0;
    for id in online {
        match hub.request_disconnect(id) {
            Ok(true) => disconnected += 1,
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, %account, "banned session disconnect failed"),
        }
    }
    tracing::info!(operator=%actor.character.name, %account, ?until, %reason, disconnected, "operator account ban");
    let length = match until {
        Some(_) => format!(
            "for {}",
            bans::remaining(until, now).trim_end_matches(" left")
        ),
        None => "permanently".into(),
    };
    let mut reply = format!("Banned account {account} {length}.");
    if disconnected > 0 {
        reply.push_str(" Disconnect requested.");
    }
    reply.into_bytes()
}

/// `op unban <character|@account>`.
fn unban(lobby: &Lobby, actor: &Session, args: &[u8]) -> Vec<u8> {
    let Some(target) = std::str::from_utf8(args)
        .ok()
        .filter(|target| valid_target(target))
    else {
        return BAN_USAGE.to_vec();
    };
    let db = lobby.db.lock().unwrap();
    let result = ban_target(&db, target).and_then(|account| match account {
        Some(account) => bans::unban(&db, &account).map(|lifted| Some((account, lifted))),
        None => Ok(None),
    });
    match result {
        Ok(Some((account, true))) => {
            tracing::info!(operator=%actor.character.name, %account, "operator account unban");
            format!("Unbanned account {account}.").into_bytes()
        }
        Ok(Some(_)) => b"That account is not banned.".to_vec(),
        Ok(None) => b"No character or account has that name.".to_vec(),
        Err(error) => {
            tracing::error!(%error, %target, "account unban failed");
            b"The server could not remove that ban.".to_vec()
        }
    }
}

/// `op bans [page]`: a header and one line per active ban, five per page.
fn bans(lobby: &Lobby, args: &[u8]) -> Vec<Vec<u8>> {
    let page = if args.is_empty() {
        Some(1)
    } else {
        std::str::from_utf8(args)
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
    };
    let now = bans::now();
    let list = match bans::list(&lobby.db.lock().unwrap(), now) {
        Ok(list) => list,
        Err(error) => {
            tracing::error!(%error, "account ban listing failed");
            return vec![b"The server could not read the ban list.".to_vec()];
        }
    };
    let pages = list.len().div_ceil(PLAYERS_PER_PAGE).max(1);
    let Some(page) = page.filter(|number| (1..=pages).contains(number)) else {
        return vec![format!("Use op bans <page> from 1 to {pages}.").into_bytes()];
    };
    if list.is_empty() {
        return vec![b"No accounts are banned.".to_vec()];
    }
    let mut lines =
        vec![format!("Banned accounts {} (page {page}/{pages}):", list.len()).into_bytes()];
    for ban in list
        .iter()
        .skip((page - 1) * PLAYERS_PER_PAGE)
        .take(PLAYERS_PER_PAGE)
    {
        let mut line = format!(
            "{} - {} by {}",
            ban.account,
            bans::remaining(ban.until, now),
            ban.banned_by
        );
        if !ban.reason.is_empty() {
            line.push_str(": ");
            line.push_str(&ban.reason);
        }
        lines.push(line.into_bytes());
    }
    lines
}

fn players(hub: &Hub, args: &[u8]) -> Vec<u8> {
    let page = if args.is_empty() {
        Some(1)
    } else {
        std::str::from_utf8(args)
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
    };
    let mut players: Vec<_> = hub.players.values().map(|player| &player.s).collect();
    let pages = players.len().div_ceil(PLAYERS_PER_PAGE).max(1);
    let Some(page) = page.filter(|number| (1..=pages).contains(number)) else {
        return notice(format!("Use op players <page> from 1 to {pages}.").as_bytes());
    };
    if players.is_empty() {
        return notice(b"No characters are online.");
    }
    players.sort_by_cached_key(|s| s.character.name.to_ascii_lowercase());
    let mut message = format!("Online {} (page {page}/{pages}): ", players.len());
    for (index, player) in players
        .into_iter()
        .skip((page - 1) * PLAYERS_PER_PAGE)
        .take(PLAYERS_PER_PAGE)
        .enumerate()
    {
        if index > 0 {
            message.push_str(" | ");
        }
        message.push_str(&player.character.name);
        if player.zone_loading {
            message.push_str(" [loading]");
        } else {
            use std::fmt::Write;
            let _ = write!(message, " [zone {}]", player.position.zone);
        }
    }
    notice(message.as_bytes())
}

/// `op invade <zone> on|off`: make a homeland zone's guards and towers attack
/// enemy-nation players (events do the same during invasions).
fn invade(lobby: &Lobby, args: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(args);
    let mut parts = text.split_whitespace();
    let (Some(Ok(zone)), Some(state), None) = (
        parts.next().map(str::parse::<u8>),
        parts.next(),
        parts.next(),
    ) else {
        return b"Use op invade <zone> on|off.".to_vec();
    };
    let on = match state.to_ascii_lowercase().as_str() {
        "on" => true,
        "off" => false,
        _ => return b"Use op invade <zone> on|off.".to_vec(),
    };
    if matches!(zone, 71 | 72) {
        return b"Guards in zones 71 and 72 always attack enemy-nation players.".to_vec();
    }
    if !crate::population::GUARD_ZONES.contains(&zone)
        && !crate::population::TOWER_ZONES.contains(&zone)
    {
        return b"That zone has no simulated guards or towers.".to_vec();
    }
    let Some(world) = lobby.monsters.as_ref() else {
        return b"Monster world unavailable.".to_vec();
    };
    world.set_guard_invaded(zone, on);
    crate::event_runtime::invade_homeland(lobby, zone, on);
    format!(
        "Zone {zone} guards now {} enemy-nation players.",
        if on { "attack" } else { "ignore" }
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(reply: Option<Vec<u8>>) -> String {
        String::from_utf8_lossy(&reply.unwrap()).into_owned()
    }

    #[test]
    fn rate_command_validates_persists_and_requires_an_administrator() {
        let lobby = crate::social::tests::lobby();
        let gm = crate::social::tests::player(&lobby, "RateGm", 1, 80);
        let other = crate::social::tests::player(&lobby, "RatePlayer", 1, 80);
        lobby
            .db
            .lock()
            .unwrap()
            .execute("INSERT INTO character_privileges VALUES ('RateGm',0,1)", [])
            .unwrap();
        let run = |who: &Session, account: &str, cmd: &str| {
            text(command(&lobby, account, who, cmd.as_bytes()))
        };
        assert!(run(&other, "RatePlayer", "op rate exp 2").contains("require an administrator"));
        assert_eq!(lobby.rates.lock().unwrap().exp, 100);
        let shown = run(&gm, "RateGm", "op rate");
        assert!(shown.contains("exp 1x, np 1x, coin 1x"), "{shown:?}");
        assert!(run(&gm, "RateGm", "op rate exp 2").contains("set to 2x"));
        assert!(run(&gm, "RateGm", "op rate noah 1.5").contains("1.50x"));
        for bad in [
            "op rate exp 0",
            "op rate exp 50",
            "op rate bad 2",
            "op rate exp",
            "op rate exp 2 3",
        ] {
            assert!(run(&gm, "RateGm", bad).contains("Use op rate"), "{bad}");
        }
        let r = *lobby.rates.lock().unwrap();
        assert_eq!((r.exp, r.np, r.coin), (200, 100, 150));
        assert_eq!(crate::rates::load(&lobby.db.lock().unwrap()).unwrap(), r);
        assert!(run(&gm, "RateGm", "op rate all 1").contains("all set to 1x"));
        assert_eq!(*lobby.rates.lock().unwrap(), crate::rates::Rates::default());
    }

    #[test]
    fn the_pvp_switch_needs_an_administrator_and_holds_after_a_restart() {
        let lobby = crate::social::tests::lobby();
        let gm = crate::social::tests::player(&lobby, "PvpGm", 1, 80);
        let other = crate::social::tests::player(&lobby, "PvpPlayer", 1, 80);
        lobby
            .db
            .lock()
            .unwrap()
            .execute("INSERT INTO character_privileges VALUES ('PvpGm',0,1)", [])
            .unwrap();
        let run = |who: &Session, account: &str, cmd: &str| {
            text(command(&lobby, account, who, cmd.as_bytes()))
        };
        let off = || lobby.social.lock().unwrap().events.gates.bot_pvp_off;
        let saved = || {
            crate::event_runtime::load(&lobby.db.lock().unwrap())
                .unwrap()
                .bot_pvp_off
        };
        assert!(run(&other, "PvpPlayer", "op pvp off").contains("require an administrator"));
        assert!(!off() && !saved());
        assert!(run(&gm, "PvpGm", "op pvp").contains("Bot PvP is on"));
        assert!(run(&gm, "PvpGm", "op pvp maybe").contains("Use op pvp"));
        assert!(run(&gm, "PvpGm", "op pvp off").contains("switched off"));
        assert!(off() && saved());
        assert!(run(&gm, "PvpGm", "op pvp off").contains("already off"));
        assert!(run(&gm, "PvpGm", "op pvp").contains("Bot PvP is off"));
        assert!(run(&gm, "PvpGm", "op pvp on").contains("switched on"));
        assert!(!off() && !saved());
    }

    #[test]
    fn bans_resolve_characters_or_accounts_and_protect_administrators() {
        let lobby = crate::social::tests::lobby();
        let gm = crate::social::tests::player(&lobby, "Gm", 1, 80);
        crate::social::tests::player(&lobby, "OtherGm", 1, 80);
        let target = crate::social::tests::player(&lobby, "Target", 2, 80);
        crate::social::tests::player(&lobby, "Offline", 1, 80);
        lobby.social.lock().unwrap().disconnect(target.player_id);
        lobby
            .db
            .lock()
            .unwrap()
            .execute_batch(
                "INSERT INTO character_privileges VALUES ('Gm',0,1),('OtherGm',0,1);
                UPDATE lobby_characters SET name='Alias' WHERE account='Offline';",
            )
            .unwrap();
        let run = |command: &str| text(command_for(&lobby, "gm", &gm, command));
        assert!(
            text(command_for(&lobby, "target", &target, "op ban Gm")).contains("administrator")
        );
        assert!(run("op ban").starts_with_usage());
        assert!(run("op ban bad'name").starts_with_usage());
        assert!(run("op ban Nobody").ends_with("No character or account has that name."));
        assert!(run("op ban gm 1d").ends_with("You cannot ban your own account."));
        assert!(run("op ban @OTHERGM").ends_with("Administrator accounts cannot be banned."));
        assert!(run("op ban OtherGm").ends_with("Administrator accounts cannot be banned."));
        let banned = |account: &str| crate::bans::is_banned(&lobby.db.lock().unwrap(), account);
        // Offline character name resolves to its account; reason keeps spaces.
        assert!(
            run("op ban alias 2h spamming the market").ends_with("Banned account Offline for 2h.")
        );
        assert!(banned("offline"));
        let stored = crate::bans::active(&lobby.db.lock().unwrap(), "offline", crate::bans::now())
            .unwrap()
            .unwrap();
        assert_eq!(stored.reason, "spamming the market");
        assert_eq!(stored.banned_by, "Gm");
        assert!(stored.until.is_some());
        // No duration token: permanent, and the first word stays in the reason.
        assert!(run("op ban @target 3 strikes").ends_with("Banned account Target permanently."));
        let stored = crate::bans::active(&lobby.db.lock().unwrap(), "target", crate::bans::now())
            .unwrap()
            .unwrap();
        assert_eq!((stored.until, stored.reason.as_str()), (None, "3 strikes"));
        assert!(run("op bans").ends_with("Target - permanent by Gm: 3 strikes"));
        assert!(run("op bans 2").ends_with("from 1 to 1."));
        assert!(run("op unban Alias").ends_with("Unbanned account Offline."));
        assert!(run("op unban @offline").ends_with("That account is not banned."));
        assert!(run("op unban").starts_with_usage());
        assert!(!banned("offline"));
        assert!(banned("target"));
        assert!(run("op unban Target").ends_with("Unbanned account Target."));
        assert!(run("op bans").ends_with("No accounts are banned."));
    }

    fn command_for(lobby: &Lobby, account: &str, actor: &Session, text: &str) -> Option<Vec<u8>> {
        command(lobby, account, actor, text.as_bytes())
    }

    trait Usage {
        fn starts_with_usage(&self) -> bool;
    }
    impl Usage for String {
        fn starts_with_usage(&self) -> bool {
            self.contains("Use op ban <character|@account>")
        }
    }

    #[test]
    fn roster_pages_are_bounded_and_loading_characters_have_no_stale_zone() {
        let lobby = crate::social::tests::lobby();
        for name in ["Charlie", "Echo", "Alpha", "Delta", "Bravo", "Foxtrot"] {
            let mut s = crate::social::tests::player(&lobby, name, 1, 80);
            if name == "Foxtrot" {
                s.zone_loading = true;
                s.entered = false;
                lobby.social.lock().unwrap().synchronize(name, &s);
            }
        }
        let hub = lobby.social.lock().unwrap();
        assert!(players(&hub, b"").ends_with(
            b"Online 6 (page 1/2): Alpha [zone 21] | Bravo [zone 21] | Charlie [zone 21] | Delta [zone 21] | Echo [zone 21]"
        ));
        assert!(players(&hub, b"2").ends_with(b"Online 6 (page 2/2): Foxtrot [loading]"));
        for page in [b"0".as_slice(), b"3", b"-1", b"18446744073709551616"] {
            assert!(players(&hub, page).ends_with(b"from 1 to 2."));
        }
    }
}
