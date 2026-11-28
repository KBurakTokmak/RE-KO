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

Migration `013-siege-schedule` moves an unedited row 5 from 20:00 to 19:50
(owner decision). Missed ticks fire late; clock jumps over five minutes and
server startup never replay a start. Pre-start notices are skipped while an
event of that kind (any war, for war rows) is already running, and a scheduled
start that cannot run is logged and sent to online operators. **Events are not resumed after a restart** (owner decision):
players inside closed event zones are moved out on their next tick.

## Shared rules

- Zone eviction is a per-session policy (`Gates::exit`): Forgotten Temple
  without a running temple and Delos during the siege countdown go to Moradon;
  war zones without their war, the losing nation in a war zone, uninvited
  enemies in a homeland and the war lockout zones go to the nation castle.
  Administrators are exempt. Dead players move after respawning.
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
- Notices are native type-7 server notices with the 1453 resource texts.
- Rewards are written to `character_event_rewards` in one transaction, then
  delivered by the player's own session tick (items, Noah, XP, NP). If the bag
  is full or too heavy the reward stays queued in the save, the player is told,
  and delivery retries every minute, after relogs and after restarts. Nothing is
  lost (owner decision; 1453 drops it); Noah over the 2.1 billion cap also
  waits, with its notice sent once per login or new reward. A reward item missing from the client tables is logged and skipped
  without blocking later rewards.
- Temporary entity IDs (30000-32767) return to the pool 10 s after death or
  when the event despawns them, after an out packet. GM summons share the pool.
- Static NPCs used by a war (keepers, warders, monuments) are armed as combat
  entities with their existing IDs; the static entry is hidden while armed.
  Players cannot damage entities of their own nation, and the siege artifact
  only takes damage from clan members outside the owning clan. Kill credit
  falls back to the last attacker's nation and clan when the top damager has
  logged out; a monument is never left dead.
- Friendly skills follow the same hostility: no cross-nation buffs or heals in
  war zones or an invaded homeland, and none across clans in a siege battle.

## Forgotten Temple (zone 55)

Iris (13015) in Moradon runs a 1453-adapted menu. Entry requires the open
sign-up window, the bracket's levels, fewer than 33 players inside and the
100,000 Noah fee, then moves to (150,150). Timeline from the start time:
sign-up 5 min (notice 199), wave notice (200), first stage at 6:15, then one
stage every 45 s up to 56 stages. Only the first summon-list row of each stage
spawns, as in the 1453 loop; rows scatter within their radius of (126,126).
When every stage has spawned and every temple monster is dead, every living
player in zone 55 receives the bracket's chest, and the zone clears 30 s later.
Otherwise the run fails at 50 min: no chests, notice 202 after 30 s, monsters
removed and zone cleared after 230 s. Death or `/town` in the temple returns to
Moradon (revived, no XP loss). Pre-start notices (198) run 5 min and 20 s
before. The 1453 client texts still advertise the original hours.

## Lunar War and Dark Lunar War (zones 61-64)

Entry is through the homeland Lunar Gate tiles while the war is open, at levels
35-83 (Dark Lunar 35-59), at most 150 per nation; the losing nation cannot
enter. Opening arms the zone's keepers and warders (half HP, a fifth of armor)
or the seven Nereid monuments in zone 64, and evicts Ardream (and, for the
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
  the war-zone exits, homeland PvP and guards turn hostile (`set_guard_invaded`)
  until the war closes. The Dark Lunar War closes on its result.
- Close at 120 min (notice 133); 60 s later all war zones and invaders clear.

The 1453 result code looks up a hard-coded online character before kicking and
invading; RE-KO does not depend on any character.

## Castle Siege War (Delos, zone 30)

Countdown 10 min (from 19:50) with notices at 10/3/2/1 min while Delos is
closed. The battle runs 20:00-21:00 (owner decision): the Center Artifact (541)
is placed on its original Delos object position, players of different clans are
hostile in Delos, and Delos sends zone ability hostility 3 (siege type 1: other
clans hostile) instead of 6 (siege disabled) until the battle ends or stops.
The clan whose member destroys the artifact becomes the persistent owner
(`castle_siege_owner`, notices 179/194, native `WIZ_SIEGE` owner update). Like
known 1453 behavior, everyone in Delos is then re-placed: the owner clan at the
castle (455/555, 790 by nation) and everyone else at the Delos start position,
on each player's next tick. The artifact is captured once per siege
(owner-confirmed); the battle continues to its end, which names the owner.
Registration follows 1453 (none).

## Border Defence War (zone 84)

Owner rules; the 1453 server only sketches this event (it never counts kills and
places no side objective). Migration `015-border-defence-war` writes `BDW_RULE`
row 1 (timings, room size, rewards, monument places, `native_ui`) and
`BDW_BRACKET` rows 1-3 (levels and monument HP/armor/resistance per bracket, for
the owner to tune). No schedule ships: sign-up opens with `op event start bdw` or
an owner `EVENT_SCHEDULE` row `{"event":"bdw","days":...,"time":...}`.

- Sign-up (5 min): each player types `bdw` (or the 1453 `+bdw`) to join or leave.
  Queues are per bracket (50-59, 60-69, 70-80) and nation, with no parties.
  Administrators, dead players and players in zone 84, the temple, the Arena or
  a war zone cannot join; queued players who go offline are dropped.
  Without a running event `bdw` is ordinary chat.
- Rooms: per bracket, repeatedly `n = min(Karus, El Morad, 8)` from each side,
  first queued first (14 against 15 gives 8v8 and 6v6; the last El Morad player is
  told no opponent was available, nothing is charged). Only players alive, loaded
  and outside those event zones at the close are matched. Several rooms run at once.
- Players are moved to their nation's 1453 start area in zone 84. After 30 s of
  loading, anyone who did not arrive is out, both monuments spawn and the 20-minute
  fight starts (native timer `0x7B 05`).
- Monuments are the client boundary stones (Karus 4060/look 14104, El Morad
  4059/look 14103) at a documented local placement near each start, because no
  reference places them. Destroying the enemy monument wins at once; a side cannot
  damage its own. Otherwise the side with more kills wins at time-out; equal kills
  is a draw. Kills count opposite-nation player kills in the room, including the
  final damage-over-time tick and Mage Armor reflection.
- Isolation: the session's `event_room` and each monument's room decide
  player visibility, NPC visibility and targeting, area skills, friendly skills,
  parties and PvP (opposite nation, same room, fight running). Chat and whispers
  stay zone-wide. Outside zone 84 rooms never apply; operators see every room.
- Deaths respawn at the own start in the same room. Disconnecting, relogging or
  leaving zone 84 is out for good; the team plays short and an empty side loses.
  A relog in zone 84 starts in the homeland (known 1453 behavior), and any
  non-administrator in zone 84 without a room is sent home.
- Result: room notices with the score, native `WIZ_EVENT` finish (`0x5F 0A`) for
  a decided room, and after 20 s everyone returns home. Rewards (local proposal,
  queued like other event rewards): 200 NP for the winning side and 50 NP for
  every player still in the room, also on a draw. The victory bonus needs both
  sides to have arrived; a stop pays nothing.

## Pending

- Border Defence War in-game checks: crystal monument rendering and placement,
  the native timer and result UI (set `native_ui` false if the client
  misbehaves), and room isolation with two rooms side by side.
- Snow War, King events, XP/Noah bonus events, war captains/commander fame,
  `WIZ_BATTLE_EVENT` result UI, Delos tax and siege registration.
- Keepers and monuments do not fight back; the owner packet on Delos entry.
- In-game checks: artifact visibility (no NPC_Looks model), temple respawn zone
  change while dead, monument look change, type-7 versus type-8 notices, Delos
  clan PvP under hostility 3 and the same-zone Delos re-placement.
