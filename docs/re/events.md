# Scheduled server events

`events.rs` is a pure state machine ticked once per second with server local
time; `event_runtime.rs` applies its actions (notices, zone eviction, spawns,
rewards). Timings, notices and win rules follow known 1453 server behavior
unless marked as an owner decision. Every event can be started and stopped at
any time with `op event` (see [chat commands](admin-commands.md)).

## Schedule data

Migration `011-world-events` imports the 1453 Forgotten Temple summon list
(`MONSTER_CHALLENGE_SUMMON_LIST`) and writes the owner schedule as
`EVENT_SCHEDULE` rows in `world_reference_rules`. Rows are JSON and stay
editable; local edits are never overwritten. Fields: `event`
(`temple|lunar|darklunar|siege|bdw`), `days` (`daily` or weekday list), `time`
(`HH:MM`, local), `enabled`, plus event rules (levels, chest, fee, capacity,
war zones, nation cap, NP per kill/death, invasion, victory rewards, siege
countdown/duration). Restart the server after editing.

| Row | Event | Default (owner schedule) |
| --- | --- | --- |
| 1 | Forgotten Temple 60-80, Blue chest 379156000 | daily 22:15 |
| 2 | Forgotten Temple 45-59, Green chest 379155000 | daily 23:30 |
| 3 | Lunar War, zones 61/62/64 by ISO week | Friday 20:00, 120 min |
| 4 | Dark Lunar War, zone 63, levels 35-59 | Thursday 20:00, 120 min |
| 5 | Castle Siege War (Delos) | Sunday 19:50 countdown, battle 20:00-21:00 |
| 6, 7 | Border Defence War sign-up, all brackets | daily 12:00 and 19:30 |

Migration `013-siege-schedule` moves an unedited row 5 from 20:00 to 19:50
(owner decision). Missed ticks fire late; clock jumps over five minutes and
server startup never replay a start. Every scheduled row is announced 10, 5 and
1 minute before its time (owner decision; for the Border Defence War before
sign-up opens). Pre-start announcements are skipped while an
event of that kind (any war, for war rows) is already running, and a scheduled
start that cannot run is logged and sent to online operators. **Events are not resumed after a restart** (owner decision):
players inside closed event zones are moved out on their next tick.

## Bot PvP switch

`op pvp off` (owner rule) keeps the natural bots out of PvP until `op pvp on`; the
state is saved in `server_switches` (`bot_pvp`). Bots in Ardream, Ronark Land and Bifrost go
home at once and start no other outing (`hunt_fields::shut`, asked for every zone of
its `FIELDS`). Switched on again, they set out for Ardream and Ronark Land at once
instead of after the usual gap (owner rule); Bifrost keeps to its hour. While it is off
they also leave an open Border Defence War sign-up and join none; rooms
already formed play on. Players may enter the zones and wars as always. A new PvP
activity of bots must ask `Gates::bot_pvp_off` too.

## Shared rules

- Zone eviction is a per-session policy (`Gates::exit`): Forgotten Temple
  without a running temple and Delos during the siege countdown go to Moradon;
  war zones without their war, the losing nation in a war zone, uninvited
  enemies in a homeland and the war lockout zones go to the nation castle.
  Administrators are exempt from this standing policy. Dead players move after respawning.
- Temple end (cleared, failed) and `op event stop temple` also emit a one-time
  `Action::KickZone` for zone 55 (known 1453 `KickOutZoneUsers`): every entered
  player there, administrators included, is marked in `Shared::kicks` and moved
  to Moradon by their next session tick (a dead player keeps the mark until
  respawn). Other zones and events keep the admin exemption.
- Login (`Gates::login_exit`, known 1453 behavior): a character saved in the
  temple always starts in its homeland; one saved in a war zone does too unless
  that war is open to it (level window, nation cap, not the loser). Other closed
  zones follow the eviction rules. The move is saved before the client loads.
- The controller lock is held from a tick's input to its applied actions, so an
  operator command never interleaves with a tick (no stale wave, armed keeper or
  gate after a stop), and despawning an event drops its unreported deaths. Gates
  are published under the database lock, so a temple sign-up (gate check and fee
  in one transaction) is ordered entirely before or after a stop; it never
  charges after the stop is published.
- A character who died in the temple and relogs starts in its homeland still
  dead and respawns there. If a login relocation fails it is logged and the
  normal eviction still runs after entry.
- Event notices use the 1453 resource texts and chat type. Known 1453 behavior
  sends the temple, war, siege and pre-start texts as announcements (`WIZ_CHAT`
  type 8, wrapped, see [protocol](protocol.md)) drawn at the top of the screen,
  scoped like the original: temple "monsters appearing" and victory only to zone
  55, the war winner text only to the winner nation and the loser text only to the
  loser nation. War keeper kills and the zone 64 status line also go to the chat
  log as wrapped type 7. Plain type-7 lines remain for what the original sends
  that way (Nereid monument capture, scoped to zone and nation) and for RE-KO additions (operator feedback, the war invasion lines, Border Defence War room and sign-up results).
  The siege end sends only 172 and, when a clan owns the castle, 186 (RE-KO; 1453 sends it with an empty name otherwise), with no 20 s banish text yet. The original sends no countdown packet for the temple or siege; the Nereid
  zone (64) and Border Defence War get native timers (the zone 64 timer is not
  sent yet).
- Rewards are written to `character_event_rewards` in one transaction, then
  delivered by the player's own session tick (items, Noah, XP, NP). If the bag
  is full or too heavy the reward stays queued in the save, the player is told,
  and delivery retries every minute, after relogs and after restarts. Nothing is
  lost (owner decision; 1453 drops it); Noah over the 2.1 billion cap also
  waits, with its notice sent once per login or new reward. A reward item missing from the client tables is logged and skipped
  without blocking later rewards. Items are stored like any exchange or drop:
  the Red/Green/Blue Treasure Chests are non-countable in the 1453 client
  table (duration 1), so each takes its own slot as count 1 and the native bag
  shows no count for them (expected, not a missing stack).
- Temporary entity IDs (30000-32767) return to the pool 10 s after death or
  when the event despawns them, after an out packet. GM summons share the pool.
- Static NPCs used by a war (keepers, warders, monuments) are armed as combat
  entities with their existing IDs; the static entry is hidden while armed.
  Players cannot damage entities of their own nation, and the siege artifact
  only takes damage from clan members outside the owning clan. Kill credit
  falls back to the last attacker's nation and clan when the top damager has
  logged out; a monument is never left dead.
- Known 1453 behavior: any NPC death pays the prototype's K_NPC `iExp` and
  `iLoyalty` (NP) by damage share, so armed keepers, warders, guards and
  towers pay it too (killed guards still drop no loot and give no quest credit).
  NPC entities read the NPC table and monsters the monster table (a prototype
  in only one table uses it). The Center Artifact (541) therefore pays its
  5,000 NP by damage share when destroyed, as the original does for every NPC.
  A non-monster NPC is hostile to the other nation, so where enemies can be
  present the static nation NPCs with `iLoyalty` above 0 (sundries, inn hosts,
  smiths; not gates, levers, monuments or spies) are armed as passive entities:
  they never attack or move, only enemy-nation players damage them, they keep
  their respawn rule, and they return to static NPCs when the event ends
  (during a Lunar/Dark Lunar war in zones 61-64, and in a homeland while it is
  invaded).
- Friendly skills follow the same hostility: no cross-nation buffs or heals in
  war zones or an invaded homeland, and none across clans in a siege battle.

## Forgotten Temple (zone 55)

Iris (13015) in Moradon runs a 1453-adapted menu. Entry requires the open
sign-up window, the bracket's levels, fewer than 33 players inside and the
100,000 Noah fee, then moves to (150,150). Timeline from the start time:
sign-up 5 min (notice 199), wave notice (200), first stage at 6:15, then one
stage every 45 s up to 56 stages. Only the first summon-list row of each stage
spawns, as in the 1453 loop; rows scatter within their radius of (126,126), on ground
that can be reached from there (`temple_floor`): the radius goes beyond the arena's walls,
and a monster behind them kept the temple from ever being cleared.
When every stage has spawned and every temple monster is dead, every living
player in zone 55 receives the bracket's chest, and the zone clears 30 s later.
Otherwise the run fails at 50 min: no chests, notice 202 after 30 s, monsters
removed and zone cleared after 230 s. Death or `/town` in the temple returns to
Moradon (revived, no XP loss). Pre-start announcements (198) run 10, 5 and 1 min
(owner decision) and 20 s (1453) before. The 1453 client texts still advertise the original hours.

## Lunar War and Dark Lunar War (zones 61-64)

Entry is through the homeland Lunar Gate tiles while the war is open, at levels
35-83 (Dark Lunar 35-59), at most 150 per nation; the losing nation cannot
enter. Opening arms the zone's keepers, warders and nation guards/recons (half HP, a fifth of armor in zones 61-63),
or the seven Nereid monuments and nation guards in zone 64, and evicts Ardream (and, for the
Lunar War, Bifrost 31, Colony Zone 71/73 and zone 75, as known 1453 behavior). Status notices run every 5 min (2.5 min in zone 64).

- Zones 61-63: killing three enemy keepers/warders wins at once; kills are
  announced with the top damager's clan and name.
- Zone 64: a monument captured by a player changes nation and look; +2 points
  per capture, +10 while holding 7 or more. Holding 7+ against 0 at 15 min wins.
- At half time without a winner: NPC kills (61-63) or monument points (64),
  then player deaths; a further tie is a draw that closes the war.
- NP per war-zone kill: +64 / -50 (1453 code defaults, owner editable).
- Result: winner notices and losers leave the zone. Only a keeper victory
  (three kills, zones 61-63) pays the 1453 victory bonus of 100,000 Noah and
  5,000 XP, to online winners standing in their own homeland (owner-confirmed;
  also for Dark Lunar). Monument, half-time, operator and draw results pay
  nothing. The Lunar War then opens the loser's homeland: winners may enter by
  clicking a nearby Victory Gate (NPC type 53), homeland PvP and guards turn hostile (`set_guard_invaded`)
  until the war closes. The Dark Lunar War closes on its result.
- The zone's static nation NPCs with K_NPC NP above 0 (sundries, inn hosts,
  smiths) are armed too, with K_NPC HP/armor. Zones 61-63 apply the guard
  scaling to them; in zone 64 the guards are scaled but these services are not.
  They are passive, damageable by the enemy nation only, and never count toward
  the three keeper/warder kills. By owner requirement (migration
  `037-war-service-respawn`) all of them in zones 61-64 respawn after 4.4 hours
  (16,000,000 ms, the zone 62 value; zone 63 no longer stays dead). A homeland
  invaded by the Lunar War winners (or `op invade 1|2 on`)
  arms its own NP-paying nation NPCs (captains, clerks, priests, class
  masters, election/king NPCs, the Lunar Gate Sentinel, "of the Key" NPCs and
  the services above) the same way, unscaled, until the invasion ends; an NPC
  killed meanwhile reappears as the static NPC on release.
- Close at 120 min (notice 133), then the banish notice (132) 20 s later; 60 s after the close all war zones and invaders clear. The invasion lines at the result ("can invade", "is being invaded") are RE-KO additions sent as plain chat lines.

Captains, result display and keepers (known 1453 server behavior, checked
against the native client dispatch):

- At 1/24 of the war (5 min of 120) while it has no result, each nation's
  captains are chosen: down the clan ranking, a clan's chief who is online in
  the war zone becomes a captain, at most five per nation (a ranked clan with
  its chief elsewhere is skipped). The nation hears `The captain(s) for ... is(are)
  [clan][name], ...` (type 8, no `#### NOTICE` wrapper; only the named captains,
  where the original leaves empty slots). The rank is fame 100 in memory only:
  `[0x58, 1, id:u16, fame:u8]` (native authority change, handled for self and
  others) goes to the captain and viewers, and player-in packets carry 100 in
  the fame byte; MYINFO is untouched because the rank is gone after a relog
  (disconnect, login and war end all drop it, and the end restores clan fame).
  Captains who die keep the rank but the nation gets the type-8 announcement
  `[clan][name], the captain for Karus has been killed`.
- Commander chat: the native client sends `WIZ_CHAT` type 13 only while its own
  fame is 100 (it colors incoming type 13 green). The server relays it to every
  online player of the nation, sender included; anyone else is ignored.
  Not copied: levers stay open to any player of their nation (owner decision; the original
  needs a captain or king), and captains do not get the 90 speed limit (the
  client moves them at class speed anyway).
- No war ranking and no result window exist for the Lunar War. The original keeps
  no per-war kill or NP ranking (kill counts are Chaos Dungeon only; war NP is
  the ordinary personal/clan ranking), and its `WIZ_BATTLE_EVENT` (0x57) is a
  server-to-database request only: the native client has no handler for it (the
  dispatch ignores 0x57). Results reach players as the notices above. What the
  client does read is the last winner, a `u8` after the position in the
  character-selection reply and the zone-change reply (1 Karus, 2 El Morad, 0
  none; it picks the loading screen). It is stored in `war_last_result`
  (nation and the decisive killer, as the original `BATTLE` row) on every
  decisive result, including operator results, never on a draw.
- Keepers and warders (NPC type 11, act type 7, melee range 7, search 14,
  delay 1.5 s) are aggressive in the original, so armed keepers now attack
  enemy-nation players in reach at the war's 30% damage scaling; their own
  nation is never attacked. Monuments (zone 64) stay passive.

War gates (NPC type 50) and their levers (type 55) are loaded for zones 61-63
and answer `WIZ_OBJECT_EVENT` as described in
[object events](world-services.md#object-events-gates-levers-warps): only the
lever's nation (neutral levers: both) may pull it while that war runs. While no
war runs in the zone every door and lever returns to its table state, so each war
starts from the same doors. Forgotten Temple (55) and the Border Defence War
(84) have no map objects in the 1453 data; their entrances (Iris, room moves)
and spawns (waves, monuments) are already event-driven and need no room/family
state machine.

Prison gates (NPC type 52) are loaded from the existing map-object rules at
original positions. During their war they start open for 30 seconds, then repeat
180 seconds closed / 30 seconds open (known 1453 behavior). Closing the war
releases them. Native `33 01 01 npc:u16 open:u8` updates animate the door and
its collision; region details and relogs carry its current state as well.
Recons and ordinary military guards are armed only for the active war, retain
the imported respawn rule, fight at 50% HP/resists, 20% armor and 30% physical
damage, reject friendly damage, and do not count toward the
three keeper/warder victory condition. Service NPCs remain services.
Victory Gate clicks require a living, loaded nearby winner in the active war
zone and an open invasion. Karus enters El Morad at (222,1846); El Morad enters
Karus at (1865,168), matching known 1453 gate behavior. Losing nations, draws,
closed wars and Dark Lunar results never grant entry.

The 1453 result code looks up a hard-coded online character before kicking and
invading; RE-KO does not depend on any character.

## Castle Siege War (Delos, zone 30)

The three castle gates (type 50, "OutSide Gate", "Inside Gate1/2") and their
levers are loaded; only the chief of the owning clan may pull them during the
battle, and they return to their table state when the siege ends or stops. The
three "Safety Zone" gates (type 52) are static.

Countdown 10 min (from 19:50) with the 1453 time announcement (177) at 10/3/2/1 min while Delos is
closed. The battle runs 20:00-21:00 (owner decision): the Center Artifact (541)
is placed on its original Delos object position, players of different clans are
hostile in Delos, and Delos sends zone ability hostility 3 (siege type 1: other
clans hostile) instead of 6 (siege disabled) until the battle ends or stops.
The clan whose member destroys the artifact becomes the persistent owner
(`castle_siege_owner`, one announcement "The base of the Knights X has been destroyed" (178), native `WIZ_SIEGE` owner update). Like
known 1453 behavior, everyone in Delos is then re-placed: the owner clan at the
castle (455/555, 790 by nation) and everyone else at the Delos start position,
on each player's next tick. Recapture (owner decision; the known 1453
server never respawns the artifact): 10 seconds after a capture the artifact is
placed again on its spot with the new owner, so any other registered clan can
take the castle, but not the current owner clan or its alliance. The per-viewer
nation 3 and the damage gate use the owner at each respawn. The battle runs to
its end, which names the last owner; ending or stopping the siege removes the
artifact, and a capture too close to the end does not respawn it.
**Tariff and treasury** (`castle_tax.rs`, table `castle_treasury`). The native
client prices a purchase as `price + trunc(price * (tariff - 10) * 0.01)` from
the zone-ability tariff, so 10 is neutral (now sent for every zone; it was 0 in
most) and the rate dialog offers 0-20. Moradon and Delos each have a rate (default
10). Purchases at any shop there (items not flagged full-price) pay the adjusted
price, and the surcharge is credited to the treasury in the buyer's transaction;
a discount rate credits nothing. Known 1453 server behavior limits this to
selling group 253000 and uses a different formula; RE-KO follows the client so the
displayed and charged prices agree. The Delos keeper (Captain Hugor, type 27)
opens `[6D,4,1,collectable,moradon,delos]` only for the owner clan chief. Client
requests are `[6D,4,2]` collect, `[6D,4,3]` rates, `[6D,4,4|5,rate:u16]` set
Moradon/Delos, `[6D,4,6,fee:u32]` dungeon fee. Replies are
`[6D,4,2,1:i16,coins:u32,collected:u32]`, `[6D,4,3,1,moradon:u16,delos:u16,fee:u32]`
and, for a rate change, `[6D,4,4|5,1:i16,rate:i16,zone:u8]` queued to every player
(the client applies it only in that zone). Failures are `[6D,4,kind,code:i16]`: -3
no authority, -5 refused (rate above 20, Noah cap 2.1 billion, dungeon fee).
Authority is re-checked in the database on every request; the keeper must be the
open, nearby NPC. The dungeon fee is refused (RE-KO has no dungeon). Treasury
funds stay with the castle across ownership changes, as in 1453.

**Registration** (`siege_registration.rs`, table `castle_siege_registration`,
decoded from the native client; the known 1453 server never answers these
requests). Arendil (Moradon, type 44) opens the menu with `[6D,3,7]`. Requests:
`[6D,3,2]` schedule, `[6D,3,3|4]` challenger list (the type 4 reply also opens
the petition window), `[6D,3,5]` defenders, `[6D,3,1,1]` apply. Replies are
`[6D,3,kind,code:i16,..]`; apply answers `[6D,3,1,code]` with 1, or -5 not in a
clan, -4 closed or already listed or list full (20), -3 not the chief, -2 castle
owner, -1 fewer than 1,000,000 Coins (native dialog text; paid and kept). Lists
are `count:u8, (name_len, name, nation, members)..` plus, for challengers,
`signed_up, chosen, fee:u32, start_day, hour, minute, end_day` (days Sunday=1;
the client fixes the end at 24:00). Applications are open Monday to Saturday,
the list resets when the siege ends or is stopped, and while it runs only
registered clans other than the owner can damage the artifact (a GM-placed
artifact has no list and is open to all clans). The menu's "Challenger" button
only closes the menu in the native client and "Assault" sends `[6D,3,3]`; the
schedule war-type byte (1 = Castle Siege War) is unconfirmed, and no cancel
packet exists in the client. The 1453 "6 chosen by clan ranking" is not
modelled.

Artifact visibility follows known 1453 behavior: spawn records carry nation 3 for
viewers in the owner clan or whose alliance id is the owner clan's id (they also
cannot damage it or register) and 0 for everyone else,
built per viewer for region, detail and broadcast spawns; damage stays
restricted server-side. A viewer who changes clan keeps the old nation until the
next region refresh. Whether the native client then targets it is an in-game
check.

## Border Defence War (zone 84)

Owner rules; the 1453 server only sketches this event (it never counts kills and
places no side objective). Migration `015-border-defence-war` writes `BDW_RULE`
row 1 (timings, room size, rewards, monument places, `native_ui`) and
`BDW_BRACKET` rows 1-3 (levels, monument HP/armor/resistance and winner NP per
bracket, for the owner to tune). Migration `016-border-defence-owner-rules`
applies the owner decisions to rows still at their 015 defaults (edited rows are
kept) and adds schedule rows 6 and 7. Migration `017-border-defence-monuments`
moves each monument still at its 015 place to the owner placement. Migration
`018-border-defence-monument-hp` raises monument HP tenfold (owner rule: an
8-player party destroyed the old monument in about 20 s) to 500000 / 800000 /
1200000 for brackets 50-59 / 60-69 / 70-80, only where the HP still holds the
shipped 50000 / 80000 / 120000. Tenfold proved too much, so
`019-border-defence-monument-hp-4x` sets brackets still at those values to four
times the original: 200000 / 320000 / 480000, and
`020-border-defence-monument-hp-2x` lowers those to twice the original:
100000 / 160000 / 240000. HP is a `u32` end to end (target HP packet included).
Owner rule: an instant single-target HP heal (Type 3, moral 2/3) cast on the
caster's own nation's monument in the same room restores its HP by the heal
amount, capped at its maximum; enemies and other rooms cannot heal it.
Owner rule: monuments weaken late in the fight. With 10 minutes left they keep
75% of their starting armor and resistances, with 5 minutes left 50% (a room
notice announces each step). The steps are `BDW_RULE` `monument_decay`
(`[[minutes_left, percent], ...]`, default `[[10,75],[5,50]]`, `[]` disables).
`op event start bdw` also opens sign-up.
Whoever dies comes back at the side's start and blinks for 15 seconds (`pvp::BLINK_MS`,
the 1453 `BLINK_TIME`): nobody can attack it and it can attack neither enemies nor the
monument, but it may walk, buff and heal. Others see it by state 3 value 4
(`transformation::shown`). A priest's resurrection gives no such time. As in 1453 there
is none in Ardream, Ronark Land and Bifrost, where the nations always fight.

- Sign-up (10 min, `signup_minutes`): each player types `cmd bdw` (or the 1453
  `+bdw`) to join or leave; a server announcement repeats 5 minutes in
  (`signup_reminder_minutes`). Queues are per bracket (50-59, 60-69, 70-80) and
  nation, with no parties. Administrators, dead players and players in a
  protected zone cannot join. Protected zones (one shared list,
  `protected_zone`): zone 84, Forgotten Temple 55, Arena 48, war zones 61-64,
  Snow War 69, suppression dungeons 81-83, Chaos Dungeon 85, and Delos while a
  Castle Siege runs. Queued players who go offline are dropped. Outside the
  sign-up window (no event, or rooms already fighting) `cmd bdw` gets the
  player command help.
- The bracket follows the current level until sign-up closes: a player who
  levels into another bracket is told and matched there; one who leaves every
  bracket is dropped with a notice.
- Natural bots fill the queues up behind the players
  ([natural bots](social.md#natural-bots)); with bots on a side the players come first and
  every room side is led by a priest while there are any (`bdw::seat`).
- Rooms: per bracket, repeatedly `n = min(Karus, El Morad, 8)` from each side,
  first queued first (14 against 15 gives 8v8 and 6v6; the last El Morad player is
  told no opponent was available, nothing is charged). Only players alive, loaded
  and outside protected zones at the close are matched; the others are never
  pulled out of their activity and leave the queue with a notice. Several rooms
  run at once.
- Players are moved to their nation's 1453 start area in zone 84. The native client opens map files without sharing, so two
  clients started from one client folder that load zone 84 at the same moment
  can fail with "Invalid Map Files"; the first client of each host (same remote
  IP) enters at once and each further one waits 3 s more (at most 15 s). Players
  leave any party on entry (like a 1453 zone change), so party chat and member lists never
  join two rooms or a room and the outside. Both monuments spawn when the room
  forms, so players see them on the way out of their start area, but take damage
  only while the room fights. After 30 s of loading, anyone who did not arrive
  is out and the 20-minute fight starts (native timer `0x7B 05`).
- Monuments are the client boundary stones (Karus 4060/look 14104, El Morad
  4059/look 14103) at the owner placement (map x, z): Karus (44, 128), El Morad
  (212, 136), because no reference places them. Destroying the enemy monument wins at once; a side cannot
  damage its own. Otherwise the side with more kills wins at time-out; equal kills
  is a draw. Kills count opposite-nation player kills in the room, including the
  final damage-over-time tick and Mage Armor reflection. Each kill also gives
  +16 / -12 NP (owner rule: half of Ardream; party split as in
  [PvP combat](skills-combat.md#pvp-combat-and-4-class-skill-behavior)).
- Isolation: the session's `event_room` and each monument's room decide
  player visibility, NPC visibility and targeting, area skills (players and
  monuments), friendly skills,
  parties and PvP (opposite nation, same room, fight running). Chat and whispers
  stay zone-wide. Outside zone 84 rooms never apply; operators see every room.
- Deaths respawn at the own start in the same room. Disconnecting, relogging or
  leaving zone 84 is out for good; the team plays short and an empty side loses.
  A relog in zone 84 starts in the homeland (known 1453 behavior), and any
  non-administrator in zone 84 without a room is sent home.
- Kills: the room reads `Ann killed Bob.` in the chat for each one, and the score once a
  minute with the minutes left (owner rule).
- Result: room notices with the score, native `WIZ_EVENT` finish (`0x5F 0A`) for
  a decided room, and after 20 s everyone returns home. Rewards (owner decision,
  queued like other event rewards, only for players still in the room at the
  end): each winner gets one Red Treasure Chest (379154000) and the bracket NP
  250 / 300 / 400 (`BDW_RULE` `win_np` is 0); losers and both sides of a draw get
  the 75 participation NP; leavers and disconnects get nothing. Migration
  `038-bdw-winner-np` (500 NP for winners, draw paid the winner reward) was
  reverted by owner decision: `039-bdw-reward-restore` sets the rule and brackets
  back where they are still 500, edited rows kept. 1453 also gives winners a
  Certificate of Victory (900017000, owner: no use) and every participant a Border
  Security Scroll (900055000, losers get only it); neither item exists in the
  original client item tables (nor the 1453 ITEM table) and nothing consumes
  them, so they are not given. The 47-level "Border Security Scroll" quest of the supplementary
  21510_Hwargo.lua checks item 900143000, also absent from the client, with
  exchange 222, absent from the client exchange table. A room where a side never
  arrived (for example a client that failed to load the map) is cancelled with
  no winner and no rewards; a stop pays nothing.

## Pending

- Border Defence War in-game checks: crystal monument rendering and placement,
  the native timer and result UI (set `native_ui` false if the client
  misbehaves), and room isolation with two rooms side by side.
- Snow War (zone 69, `SNOW_BATTLE`; zone 69 objects are not loaded), King
  events and XP/Noah bonus events. Known 1453 server rules for Snow War:
  - basic attacks deal 0 damage; the only castable skill is the snowball
    (490077), which deals a fixed 10 damage;
  - max HP is 100 (300 for a captain or king), regenerates a flat 5 per tick,
    and is restored on leaving the zone;
  - a kill pays the killer 2000 Noah plus NP and counts a death for the victim's
    nation; party NP is not split and monster kills give no Noah there;
  - entry is allowed only while the snow battle is open (an operator command
    opens it).
- Captain in-game checks: the captain icon and green commander chat, keeper
  melee against the enemy nation, the loading screen after a winner.
- The owner packet on Delos entry.
- In-game checks: artifact visibility (no NPC_Looks model), temple respawn zone
  change while dead, monument look change, the type-8 top-of-screen
  announcement in the 1453 client (one line at a time, not in the chat log), Delos
  clan PvP under hostility 3 and the same-zone Delos re-placement.
