# World, inventory and NPC services

## World clock and weather

Login and completed zone transfers send the host’s local calendar and current sky. The client then advances its own sky clock. Loaded clients receive changed weather on a six-second check. Everyone shares one hourly roll. The supplied 1453 server rolls 0–100 inclusive, with 0–1 for snow, 2–6 for rain and the rest for clear skies. Clear weather keeps half of intensity above 70 and otherwise uses zero. Zones 32, 33 and 48 receive clear weather with the global intensity. The client also forces clear skies in zone 31.

Native 1453 dispatch at 0069C086 reads five little-endian shorts for time. The weather reader at 006A3C20 takes a kind byte and intensity short. Open-KO corroborates both in GameProcMain.cpp. The server policy follows the supplied GameServerDlg.cpp UpdateGameTime and UpdateWeather. MagicInstance.cpp discards the return value of GetWeatherDamage, so the forecast has no combat modifier.

For LAN testing, an administrator can type `op weather rain 60`, `op weather snow 60` or `op weather clear 0` in All chat. The override lasts until the next local hour. Intensity accepts 0–100 and the client applies its own visual limits.

## Population, visibility and AI

Offline imports use supplied1453 K_NPCPOS/K_NPC/K_MONSTER and original client
appearance tables. The reference roster has2445groups/6568instances across25
zones; old Moradon has59NPCs and474monsters. Content is local imported data,
not bundled assets. Separate training fixtures are retained by imports.

Source spawn rectangles, counts, respawn timers, movement modes and conditional
metadata persist in SQLite. RegenType0 uses the source timer; type1 is an initial
one-life spawn. Unsupported event conditions await controllers instead of guessed
schedules. Dungeon-family metadata alone does not suppress initial spawns.

Rare bosses use `world_boss_pools` and `world_boss_members` over the existing
source spawn rectangles: one living boss per name/zone, choosing a random source
location. Current imports define37pools/185candidate entities in home castles,
Eslant, old Moradon and Colony Zone: Talos, Harpy Queen, Deruvish founder, Snake Queen, attila,
Kekurikekukaka, Hyde, Antares, Shaula, Samma, Troll King and Dragon tooth where
source rows exist. Faction zones have independent pools. No missing locations
are invented. Death by direct damage or DoT starts a six-hour timer; ordinary
loot/XP/quest credit is unchanged. Every server start spawns all configured bosses
and resets timers; cooldowns are memory-only. Manual admin summons remain separate.

Evidence: supplied1453 AIServer `ServerDlg.cpp` creates each K_NPCPOS row/ordinal
and assigns `sRegTime * SECOND`; its `Npc.cpp` regen fallback is overwritten.
The supplied data has multiple candidates alive independently and mixed four-hour/
32000-second timers. Grouping, six hours after death and restart resets are
explicit owner requirements overriding those customizations.

Colony Zone71 adds14 pools over63 existing candidate instances: Lobo, Lupus,
Lycaon, Barrkk, Barkirra, Lesath, Shaula, bone collecter, Duke, Bishop, Bach,
Javana, Samma and Orc bandit leader. Both leader prototypes share one name pool.
The imported primary timer is16000seconds (4h26m40s); the existing owner policy
uses21600seconds after death instead. The source candidates remain in place,
with only one selected per pool. Riote, Atross, Blood Don, Undying, bandit
officers and other ordinary groups are not deduplicated or retimed. Existing
Ghost of Manes/Odin event conditions are unchanged.

Visibility uses48m regions and a3x3 view, native1C lists and1D requested details.
Requests are bounded, deduplicated and restricted to nearby living entities.
Cross-region movement immediately updates visibility. Client movement packets
include predicted endpoints: account for prediction leads without treating them
as actual instantaneous travel or dropping valid direction changes.

AI uses imported aggression, damage, reach, speeds, search/leash and stand time.
Act types1/2 remain passive until attacked. Damage contributors can trigger
retaliation beyond the smaller proximity-search radius, subject to the source
reaction guard. Threat reset is separate from XP/loot damage contribution history.

Chase pacing (`npc_ai.rs`; step cadence, post-swing wait and tracing attack follow
known 1453 server behavior and [Open-KO](https://github.com/Open-KO) AIServer,
the leash is an owner rule):

- Chase is discrete: every 1500 ms (`CHASE_STEP_MS`) the monster snapshots the
  target position and commits to a leg toward it, at most `run * 1.5` m (scaled
  by speed percent and slow) and never past `reach`. One move packet is sent per
  leg (speed = leg / 1.5 s, destination 1/0.85 ahead so the native client's
  distance*0.85/1.5 rendering matches); the server position follows the fixed
  goal and is not re-aimed until the next step, so strafing gains distance.
- A swing or instant spell freezes movement until `next_attack` (attack delay,
  +1000 ms for byMagicAttack 4/5 instant spells) plus a 250 ms reaction
  (`REACTION_MS`); cast roots keep blocking and get the same post-freeze. A
  250 ms reaction also precedes the first chase step after acquiring or switching
  target and the first swing after arriving in reach. Damage taken never shortens
  a wait. The known servers freeze for the whole attack delay with no range check.
- Tracing attack: a melee monster (byDirectAttack 0, not move type 4) whose attack
  is ready may swing while chasing when the target is within reach + 1.0 m
  (`CHASE_HIT_MARGIN_M`, owner-chosen small margin). It sets the cooldown but
  does not freeze movement.
- Hold margin (owner-chosen anti-jitter rule): a monster already standing in
  reach keeps its place, and keeps swinging, until the target is farther than
  reach + 1.0 m (`CHASE_HIT_MARGIN_M`); the flag also survives an aggro switch.
  Without it, neighbouring players that alternate as target (or a target
  that shifts a few decimetres) made monsters, notably 2.5 m-bulk Harpies,
  take tiny chase legs forward and snap back after every swing. The hold
  applies to melee monsters only (like the tracing swing); casters, ranged and
  stationary monsters keep their exact reach. Magic-capable
  melee monsters (byMagicAttack 2) use the same melee reach and are unaffected
  otherwise; the known servers likewise truncate range checks to whole metres.
- Aggro and leash (owner rule): a monster gives up and returns home once it has
  chased 30 m (`CHASE_GIVE_UP_M`; search range + 2 m for monsters that search
  farther, so they reach a target they picked up) without being damaged. The count restarts at the
  monster's position whenever it takes damage (direct or over time) and when it
  picks a target, so a player who keeps damaging it keeps the chase. A monster
  that no player has hit during the chase gives up after 10 m instead
  (`UNHIT_GIVE_UP_M`, owner rule), unless the target is still within the
  monster's search range of its home or of where the chase started (a player
  standing still is reached; a monster that gave up would only pick the target
  again on the way back). There is no other distance-to-player cut-off. Known 1453 server behavior differs: a tracing
  monster drops its target and stands still (no walk home) once it is farther
  from where the chase started, or the target is farther from it, than its
  tracing range (if that player has damaged it) or its search range + 2 m
  (otherwise). In 1453 data, tracing ranges are mostly 45-60 m. The owner rule
  above replaces it.
  Existing aggro switching to a higher-threat attacker is unchanged.
  Guards, roaming, return-home and movement type 4 are unchanged.
- Ticks land a few ms late; a step within 125 ms (`TICK_SLACK_MS`) of its end
  counts as finished so the next step is not held a whole tick (rubber-banding).
Native1453 NPC_MOVE dispatch006A7DD0 calls MoveTo00477F10. That method sets
rendered speed to the distance to its destination times0.85/1.5, corroborating
Open-KO PlayerNPC::MoveTo/Tick. Sending only each250ms simulated step as the
client destination caused accumulating visual lag and false melee range failures.
Movement now sends a destination ahead by speed*1.5/0.85 along the current
heading while keeping authority at the simulated position. Arrival sends the
actual stop immediately; entering attack range, losing pursuit and finishing
return also cancel the previous destination. A future destination may extend
past a planned stop; it is replaced by that stop on arrival, before the client
continues past it. Coordinates remain within protocol bounds. This is a local
synchronization adaptation to the existing250ms simulation, not recovered retail
AIServer scheduling. Native-interpolation regression covers walk/run speeds,
arrival, basic-melee visual distance and no overshoot beyond packet rounding.
Player observations use the validated forecast's elapsed current point rather
than making monsters chase a position up to1.5seconds in the future.
Monster melee reach includes at most half a coordinate cell diagonally
(about 0.071 m). This lets a creature attack when its final rounded chase
step stops just outside the nominal range, as observed with Apes at 2.138 m
from a 2.10 m target.

Movement1/2 performs bounded idle roaming;0/4 do not. Movement3 patrols
(`patrol.rs`, monsters and guards) follow known1453 server behavior: spawn
route points (4+4 digits of game coordinates per point) are walked once in
order with the normal stand pause, then the creature stands still (no looping
or back-and-forth). A point within 41 m counts as next; after combat or a
leash return a creature farther than that resumes from the nearer of its last
and next point if within 100 m, else steps 40 m toward the first point, and a
leg over 100 m is dropped. A guard back from a fight restarts its route; a
respawn restarts any route. Movement2 only roams (its path is unused) and a
type 2/3 spawn without points roams as type 1 in the source. The supplied
1453 data stores most routes mangled by a numeric import (scientific
notation, e.g. town guards and judges); those cannot be recovered, give no
route and stay stationary. Open-KO ships no spawn data; migration
`021-patrol-routes` fills four Moradon-area guards (zones 11/12) from the 2086
routes where the facing, start point (inside the spawn box +2 tiles) and the
surviving mantissa digits match, keeping the first two points. Other 2086
rows differ from 1453 and are not used; Moradon (21) is a different map. So
only intact rows patrol: those four guards and the zone63 hosts (static NPCs,
one point each). Facing from a two-point route and the per-NPC formation offset
(zero for single-NPC rows) are not applied. Monsters move in straight lines through walls, as in the
original game; the owner keeps that (no terrain pathfinding) so they cannot be
lured into obscure places or clipped.

No help calls (owner decision): group monsters (act types 3/4) and bosses
do not call same-family or any other monsters when engaged, so hitting one
monster never pulls its neighbours. The known 1453 server has a family and boss
call, and RE-KO once implemented it, but it made fights swarm
the player and the original client showed no such behavior. A monster fights
only when it aggroes by its own search range and aggressiveness, or when it is
hit itself. Spawn data has no boss minion link (the spawn `group` value is only
sent to the client), so nothing else was removed. Remaining: healer assistance
(WORLD-03), monster-versus-NPC fights (known 1453 monsters only search players;
only guards search NPCs, so none exist). War-zone guards (61-64 during events,
towers and guards in 71/72) are covered above.

### Town guards

Guards (`byType`11 spawns) in zones1, 2, 11, 12, 21 and72, and Guard Towers
(`byType`62) in zones1, 2, 11, 12, 71 and72, are simulated world entities (`Role::Guard` in `monsters.rs`, logic in `npc_ai.rs`). Their spawn
packet is unchanged from the former static NPC. Outside their events, war-zone guards (61-64) stay
static. Combat stats come from the imported 1453 NPC table (`OBJECT_NPC`).
- Search: the nearest living hostile monster within14m (`GUARD_AGGRO_M`),
  passive monsters included. Hostility follows known1453 server behavior: guards
  of nation0 are friendly, otherwise other nations (and nation3) are hostile;
  all imported monsters are nation0. Known1453 servers pick the farthest unit in
  range; RE-KO picks the nearest (owner choice).
- Guards ignore other guards, rare-boss candidates, one-life/event spawns and GM
  summons (regen type1); suppression rooms lie outside guard zones.
- Enemy players (owner requirement): in Colony Zone71 and Ardream72, and in any
  zone an event or `op invade <zone> on` marks as invaded, guards and towers
  attack living, visible, non-GM players of the other nation, preferring players
  over monsters. The invaded flag is in memory only (lost on restart); a
  Lunar War invasion sets and clears it ([events](events.md)). Guards chase within their14m aggro range and20m leash and
  strike in melee (the heal in the table for priest guards is not cast); towers never move or target monsters and cast their first
  magic slot (1453 fire spells) at players within their attack and spell range
  (≤30m).
  Same-nation players are never attacked; elsewhere guards ignore players.
- Leash: a target farther than20m from the post (`GUARD_LEASH_M`) is dropped
  and the guard walks back. Guards never chase beyond that; only movement1/2
  guards idle-roam around the post, and movement4 guards do not chase.
- Melee: reach `1 + bulk×size/100`, the attack delay paces swings. Known1453
  NPC-versus-NPC damage: hit-rate/evasion selects great success (70-130% of
  damage, armor ignored), success (70-130% of damage minus armor, or0) or miss;
  capped at32000. Monster evasion is not imported yet, so a monster's hit rate
  stands in for its evasion (approximation).
- The world applies strikes under its lock, re-validating zone, reach and life,
  and broadcasts `[0x08,1,result,guard,target]` (0 miss, 1 hit, 2 kill) to
  sessions that see either side, an observer `0x22` HP update and, on a kill, the
  shared death path (`0x11`, boss timers, gate-out, respawn).
- Monsters do not fight back and keep their player target (known1453 behavior).
- Credit rule (owner requirement): once a guard lands damage on a monster, its
  death grants no XP, NP, loot or quest kill to anyone, solo or party, even
  after regeneration or a leash reset, until it respawns. Known1453 servers only
  reduce XP proportionally and still give loot to the top player.
- Player attacks (owner decision, as on known 1453 servers): wherever guards
  attack players (71, 72 and invaded zones), enemy-nation players may hit,
  area-target, curse, stun, slow, provoke and reflect onto guards and towers
  (`World::affectable`). Same-nation players, and everyone in other zones, still
  cannot; nobody can heal-target them, and the target bar always works. A
  stunned or sleeping guard stops moving and striking; a provoked guard targets
  the enemy caster within its leash. A killed guard grants no XP, NP, loot or
  quest credit, forgets its target, respawns on its normal timer and keeps
  fighting back. War zones 61-64 have guard entities only while their event runs.
  Supplied 1453 data flags Moradon guards friendly to monsters;
  RE-KO follows Open-KO and the owner requirement instead.
- Hunting bot attackers: a hunting bot (`docs/re/social.md`, "Hunting bots") is a
  monster target registered each tick (`World::observe_bots`, drains the strikes
  queued for it) and a damage source applied by `World::bot_strikes` (the guard
  strike pattern: revalidated in range, huntable, `finish_death` on a kill).
  Only ordinary monsters qualify (`hunt_view`: kind 0, normal regeneration, no
  event owner, not summoned, not a rare-boss candidate, with an attack rule).
  Bot damage is stored under `#<id>`; every reward reader goes through
  `Mob::reward_damage`, which drops those keys, so a bot-only kill grants nothing
  and a mixed kill credits only players. Guards never target bots, and the
  monster scans group observed players by zone first.
- Live checks pending: native guard attack animation on a monster, the death
  animation on result2 with `0x11`, smooth speed-7 runs and tower spell visuals
  on enemy players.

### Monster spells

Monsters cast their first magic slot (`npc_magic.rs`, `npc_ai.rs`), following
known1453 server behavior. Casting mode `byMagicAttack` comes from migration009.
- `byDirectAttack`1 chases to within5m and casts there; 2 casts from its attack
  range when the target is outside melee reach and melees otherwise. Local choice:
  a cast never starts beyond the spell's own range, so such monsters close in;
  known1453 servers cast from attack range and the spell then misses.
- `byMagicAttack`2 turns about10% of melee swings into an instant single-target
  spell; 4/5 do the same and the next attack waits an extra second.
- Only the4/5 roll uses an area: an enemy-area spell (moral10) is centred on the
  victim. Long casts and mode-2 rolls hit the single target. Known1453 behavior
  hits nobody when the4/5 roll picks a single-target spell; RE-KO hits the victim
  instead (local choice).
- Casts with a table cast time send phase1 first and land after that time
  (×100ms, as for players). A stun, death, invisibility or the target leaving
  range cancels the cast. Monsters pay no mana and ignore recast times; their
  attack delay paces casting. The second and third slots are never used, so
  monster heals and secondary spells stay inactive, as in1453. The known 1453
  server has healer AI (type 40), but no 1453 monster or NPC row uses it.
- Damage against players uses only the victim's elemental resistance:
  `230×first/(resistance+250)`, a0.85–1.15 spread, then divided by3. Single
  targets must be within the spell's range. Area spells hit visible, living,
  non-GM players within the radius of the victim.
- Each victim applies its hit in one save transaction: HP, Mana Shield, Mage Armor
  reflection, mana change (DirectType2/3), HP absorb (8) or current-HP drain (9)
  healing the monster, damage over time in two-second ticks, Type4 debuffs
  (blocked by immunity categories29/30; cold slows can be resisted; max-HP and
  stat debuffs clamp current HP/MP) and a two-second lightning stun with about a
  21% chance below125 lightning resistance and none above. A durational
  DirectType2 spell takes its first amount as HP. Mage Armor reflects instant
  damage spells (known1453 behavior) and, as an existing local rule, physical
  monster attacks; not DoTs, drains or mana spells.
- Spell packets (`0x31`) reach the victim and players who can see the caster.
  Monster-caused deaths clear temporary effects (keeping item scrolls) and notify
  bystanders, trades and challenges.
- Some data cannot be used: skill301021 has no client row and300269 has no1453
  server row. Whether the client draws projectile models without a flying
  phase needs an in-game check.

Complete character assets take precedence over the table joint/animation fields,
following Open-KO `CPlayerBase::InitChr` and `CN3Chr::Load`. The radius reader
resolves the root skeleton from original NPC_Looks column15 (`.n3chr`) when
present. Felankor appearance6200 has reversed table joint/animation filenames;
its valid `Chr/mon_dragon.n3chr` names `Chr/mon_dragon.n3joint`. Reading that root
restores the original model radius and admin summoning without modifying assets.
Malformed, missing or unsafe character paths remain rejected.

## Inventory and services

Item attachment uses original ItemOrg column12. Placement handles both hands,
two-handed conflicts, pants and both rings, preserving displaced items
atomically. Primary stat, direct HP/MP, resistance and accuracy/evasion bonuses
feed effective attributes; see [combat](skills-combat.md). Incoming equipment,
including a bag item displaced into an equipment slot, validates original race,
class family/subclass, base allocated stats and rank/title requirements. Level
bounds come from imported supplied1453 ITEM ReqLevel/ReqLevelMax. Existing
equipment is not automatically removed; slot mapping and displacement are unchanged.

Evidence: Open-KO `UIInventory.cpp::IsValidRaceAndClass` checks ItemOrg13/14
and stats30..34 plus conditional Item_Ext48..52; bonuses do not satisfy base-stat
requirements. Rank/title use ItemOrg28/29 plus Item_Ext46/47, against currently
modeled zero rank/title. The known 1453 server checks each item's own ITEM row
(level bounds and ReqStr..ReqCha). For INT those rows keep the base value, while
the extension formula adds the upgrade increment, so the formula can demand more
than that server. Owner rule: never stricter than the 1453 server. Migration 042
imports `ITEM_REQUIREMENT` rows (5640 items, all INT needs, for example Mage
Cotton Robe(+7) 62 not 74; data in `data/item-requirements.json`) and the server
takes the lower value per stat. A 1453 client was observed sending the equip
request for that robe at INT 70.
Native UI does not enforce ItemOrg level on ordinary
equipment: the starting dagger has client level8 but server level1, so client
level is not substituted for missing server rules. Other special weapon effects
remain incomplete.
Respect native UI ownership when sending inventory acknowledgements; see
[protocol](protocol.md). Delete-item success/failure must release client waits.

Shops support buying/selling and source stock. Sundries exposes repairs; fees
and tariff initialization use the verified transaction flow. Innkeepers expose
account-shared storage:192slots, eight pages of24, with validated deposit,
withdrawal, stack/bag moves and bank coins. All transactions check ownership,
quantity, range, capacity, weight and applicable coin caps before commit.

Magic Hammer uses the positive type-3 repair effect in the original skill
tables. It consumes one use and restores worn or broken equipped items to
their original maximum durability in one transaction. Each repaired slot
receives a native durability update, and equipment stats are recalculated.

Owner-defined economy defaults live in `config/item-balance.json` and migration
`007-potion-balance`, persisted as ITEM_ECONOMY rules. The ten shop HP/MP potions
have half their original weight. Seven cost20percent of original price; Water of
favors, Potion of wisdom and Potion of soul retain75percent (5250,5250,11250Noah).
Speed+ Potion800015000 costs1000Noah at Sundries stock, including Moradon; its
weight stays unchanged. Prices are absolute, so restart/reimport does not compound
discounts. The shared item catalog applies overrides to buying, resale and every
server bag-weight/capacity calculation, including already-owned items. Existing
balances, quantities, drops, skill effects and ordinary creation grants are unchanged.

These overrides are **server-side only** by owner choice. Original client tables
retain their prices/per-item weight text and may enforce old local affordability
or weight checks before sending a purchase request (Open-KO
`UITransactionDlg.cpp::ItemCountOK`). Server replies use the new actual balance/weight.
Do not alter client tables or falsify server balances to conceal that limitation.
Storage preserves the count of an existing item stack even when the original
client table marks that scroll nonstackable. It may move into an empty slot,
but separate nonstackable stacks cannot merge. This matches supplied1453
`ItemHandler.cpp::WarehouseProcess`; the captured Magic Shield Scroll request
deposits18 items. No item-table or character-data rewrite is needed.
Native money transfers use page/source/destination255 sentinels. They bypass
item-slot validation and retain the same atomic ownership, balance and coin-cap
checks. Opcode45 requests and refusals are captured; successful transfers log
the action and character balance before/after for debugging.

Delos uses the existing original1453 K_OBJECTPOS gate groups301..305 and the
five destinations from Open-KO `siege_0722.smd`: nation-specific Moradon returns
and the neutral20,000Noah Abyss entrance. Database migration `001-delos-travel`
adds absent routes, validates matching gate nations/destination starts and refuses
conflicting local records. See [database setup](../setup.md).

Type25 mantle clerks, including Habice, open the native cape window with3C1B
instead of searching for a QUEST_HELPER row. Supplied1453 NPCHandler::NpcEvent
and native006B89AC agree. Source NPCHandler::HandleCapeChange requires a
promoted clan leader. Native70 purchases now validate the nearby service,
leadership, original Cloak.tbl grade/price and wallet before atomically saving
the cape. Training clans receive error-1 without a charge. Knight promotion,
key pickup and persistent capes are described in [social systems](social.md).

The Moradon anvil is **map object5001**, kind24, at approximately337.888,389.948,
not Heppa's character model. Original OPD event5001/type8/status1 and supplied
K_OBJECTPOS agree. Its special-object spawn must include status1 to reveal the
native shape. Resolve an object-click ID0 only to the matching nearby anvil;
reject forged nonzero IDs. Normal/preview upgrades match source recipes,
reagent multisets, item classes and valid original-client result items. Preview
consumes nothing; failure burns the origin. As for natural bots, committed
normal +7 to +8 attempts and every rebirth level upgrade announce success or
failure globally to both nations, with the English item name and target grade.
Successful notices use type 7 (yellow); failures use type 5 (the original
client's orange-red shout color), for players and bots alike.
Previews, refused requests and rolled-back transactions are silent.
Reverse Scroll conversion uses source
recipes plus the owner-requested plain-weapon compatibility rule. Accessory
compounding is described in [rates](upgrade-rates.md#accessory-compounding);
remaining specialist branches are separate. See [rates](upgrade-rates.md).

### Item sealing (`0x5B 08`)

Request: `5B 08 type i16(-1) item:u32 bag_pos:u8 len:u16 password` (type 1 seal,
2 unseal, 3 Krowaz bind). Reply: `5B 08 type result` plus `item:u32 pos:u8` on
success and on a wrong password (result 1 ok, 2 failed, 3 not enough Noah, 4
invalid code). Known 1453 server behavior: the flag byte of the native item record
is 4 for a sealed item (MYINFO bag/equipment records, inn list; the `0x3D`
count-change packet carries no flag, its byte is the new-item marker); it is a per-item column (`flag`) on `character_inventory`,
`character_equipment` and `account_storage`, so it follows an item between bag,
equipment and inn.

Rules: bag positions 0..27 only; the item must match the request; an already
sealed item cannot be sealed again, only sealed items unseal; password 1..20 bytes (1453 allows 8; the native field accepts more);
sealing costs 1,000,000 Noah (wallet packet sent), unsealing is free; the check
and the write are one transaction, so a replay is refused without a second charge.
Password hashing/verification runs on a blocking thread holding a login slot,
outside the database lock; the transaction then re-checks the item, flag, Noah and
stored hash. Requests closer than 1 s in one session answer 7 (too soon); sealing
is refused (2) while trading or running a stall. Accessory compounding refuses a
sealed origin item.
The known 1453 server compares the code with a pre-set account seal password; RE-KO
has no way to set one, so (owner decision) the first successful seal of an account
stores its password (Argon2id, `account_seal_passwords`) and later seals/unseals
must give the same one. Krowaz binding is answered "Seal Failed" (no client data).

Blocked for sealed items (known 1453 behavior): trade offers, NPC sale, selling
stall listing, letter attachments, anvil upgrade origin, and item destroy/drop
(`0x3F`); stacks never merge into or out of a sealed stack (purchase, loot, mail
claim, inn). Inn deposit/withdrawal and equipping are allowed and keep the flag.
Rolling the binary back past migration `026-item-seal` requires restoring the
pre-update backup that the database manager creates.
Not verified against the native client: the exact success handling of the window
and the sealed-item tooltip; the client's password field may accept more than 8
characters, which the server refuses with result 4.

## Loot

`cmd autoloot` toggles automatic pickup for the current login; `cmd autoloot on`
and `cmd autoloot off` set it explicitly. It starts off on reconnect. The
isolated verified client profile also forwards the `/autoloot` slash spelling
through ordinary chat; other native slash commands retain their original
dispatch.

Once per second, automatic pickup processes up to 32 owned bundle entries within
60 m for both solo and party players. It uses the same transactional pickup and
party routing as manual loot. Manual loot keeps its approximately 15.56 m range.
Life, zone, ownership, coin cap, capacity, weight and stack checks still apply. Failed/full-bag pickups leave the drop available;
there is no direct grant or repeated payout. Pickup pauses while near an active
NPC service/anvil context to avoid changing icons owned by that window; moving
away resumes it. The command and its status reply are private.

The former opt-in command `cmd autoloot ranged` is an alias for `cmd autoloot on`.

Owner drop-rate rule (migration 031): ordinary Kecoon drop tables drop the
Kekuri Ring at 10/10000 (1 in 1000) instead of the source 200/10000 (2%); the
Kekurikekukaka boss tables keep 7500/10000. Migration 071 (owner rule) lowers it again:
3/10000 (about 1 in 3300; the table counts in 1/10000 steps) for basic Kecoons and
the weaker kinds, 4/10000 (1 in 2500) for captains, berserkers, mages and dragoons.

Owner rule: "... of Destruction" armour and "Talia skin" are quest rewards and never
drop. The generated armour numbers of some Karus races matched them, so that roll
now gives nothing (`loot_generation::quest_armour`).

Owner rule: unique accessories (Elf-Metal, Golden, Silver Earring, Belt of Life,
Elf Belt, Warrior Pendant and the like) drop only from bosses' own tables; the
Kekuri Ring from Kecoons is the one exception. The fixed tables and item groups
hold uniques on bosses only. Generated drops (slots 0-1, grade code) never make an
earring or belt of rarity 10 (item ids ending 101-109, the Bronze to Agate Earrings
and Belt of Life to Glass Belt): that roll gives nothing (`loot_generation.rs`).
The generator cannot reach rarity 11 and up (Elf Belt, Warrior Pendant, ...).

Burning Skeletons (migration 072, owner rule): their slot-1 item group 20777 (stat
accessories, coins and keys, 1 of 30 each) drops at 300/10000 in El Morad and Karus
(3601, 3651: each item about 1 in 1000 kills) and 600/10000 in Desperation Abyss
(3671: about 1 in 500); the source had 1000.

Troll, Troll Warrior, Troll Berserker and Troll Captain (drop tables 1721-1724, 1741-1744, 1771-1774, 6915, 6918) drop their generated item (slot 0, grade code 8) at 3800 instead of 7200, like other grade-8 monsters such as Apostle and Harpy (migration `040-troll-generated-drop`; Troll King is unchanged).
Scolar and Cardinal (drop tables 1204, 1211, 1250, 1254, 6910) also drop their generated item at 3800 at most (migration `043-scholar-cardinal-generated-drop`; owner rule, Scolar 1200 was already 3800).
Harpy and Raven Harpy (drop tables 2201, 2221, 2251, 6928, 2202, 2222, 2252, 6919) drop Mirage Dagger(+1) at 500 instead of 1500/1800 (owner rule, migration `044-harpy-dagger-drop`; the 1453 table had 1000), and at 99 since migration 076.
High class items (item class 3: Mirage Dagger, Shard, Raptor, Glave, Salamander and Elixir Staff, Chitin Shell, ...) are rare on ordinary monsters (migration `076-high-class-drops`, owner rule): one such item drops in about 0.33 % of the kills, the Mirage Dagger of the Harpies in 0.99 %. A direct slot has that chance; a group slot is lowered as a whole until its commonest high class item is there, so its other items get rarer too. Bosses and boss-like monsters (Lobo, Orc bandit officers and leaders, Glutton, Ultima, Felankor, Isiloon) keep their tables. The generator (slots 0-1, grade code) makes no high class item.

Monster loot (migration 036, data in `data/monster-loot.json`): monster loot follows the
[Open-KO 1298 loot data](https://github.com/Open-KO/OpenKO-db); where that has none, ours is
kept. Quest materials the 1453 quests need are kept at the higher of the two chances (displacing
potions, arrows or rare scrolls); Abyss items and keys, Silver bar, stat enchant scrolls and
equipment follow Open-KO. Blessed Upgrade Scroll is at most 3/10000, group 300 included, on
ordinary werewolves, Cardinal and Haunga, and 3/10000 on Pincers scorpion, Bearded Ruminant,
Dragon Tooth commander (8011) and the Apostles of Flames and Piercing Cold; Ronark Land's
Apostle of Piercing Cold (8014) has 3% (5% before migration `078-blessed-scroll-drops`, owner
rule, which also gives Doom Soldier and Dark Knight 1% instead of 3.3% and the Meganthereon of
Ardream 0.5% instead of 1%; groups 30300 and 30301 are group 300 with fewer of that scroll and
empty places, so the other scrolls stay as frequent). Bulcans, Gavolts, Bandicoots and Kecoon bone collectors
also drop the 1453 Low Class upgrade scroll. Ardream clones (prototypes 69xx) use the loot of
the same monster elsewhere, and Ardream Dark eyes uses Loup-garou's. Monsters without loot in
both sources stay empty ([Quest] monsters, Orc bandit archer 7002, Giant Rock, gates, towers).
Worms drop no Sapphire, Opal or Crystal (group 20121 is 20120 without them). Saber tooth drops
Silver Feather at 65%. Groups 20000+N hold Open-KO 1298 group N where it differs from ours;
group 20140 also has the 1453 Low Class upgrade scroll. XP and coins are unchanged. A drop table
is replaced only while it still equals its shipped previous state (rows with item 0 or chance 0
ignored); tables edited through the admin tool are kept, and missing groups are added while
existing ones are kept. The migration is idempotent and runs after 031 and 033, whose rows it
supersedes.

Supplied AIServer/Npc.cpp GiveNpcHaveItem/ItemProdution and GameServer delivery
handlers are the reference. Each death generates once; the largest credited
direct/DoT damage contributor owns the bundle. Training fixtures do not drop loot.
The native client removes a bundle with its corpse NPC, so a region refresh keeps
corpses the client already shows (still in view) instead of sending them
`REGION_NPC_OUT`; they leave when out of view or when the monster respawns.
Without this, area kills followed by a step into a new region lost their loot.

Loot editing: the admin tool's Monster drops tab edits these tables in the save
(not the tracked world template; a fresh save from the template lacks the edits).
A drop table has exactly five slots (0..=4) because the client loot window shows
coins plus five items. Slots 0-1 take a generated-item grade code (below 100) or an
item group id (100 and up, exactly 30 entries, one picked uniformly per kill, entry 0
= nothing); slots 2-4 hold the item itself. A slot with a plain item id below slot 2
is read as a group id and drops nothing. Loot is read at server start only. Tables
created by the editor use ids from 50000, groups from 900000.

Monster experience and national points are the `iExp` and `iLoyalty` strings of the
monster reward rule, read on every kill (no restart); the admin tool edits one monster
or multiplies all of them. The server's live rate stacks on top.

- Coins are random70..100percent of iMoney; values>=32767 become32000.
- Five independent1..10000 rolls use imported source chances. First two slots
  select among30-entry groups, including empty entries; low group IDs support
  MAKE_* procedural generation. Final three slots use direct item IDs.
- Direct arrows in391010000..392010000 drop20; group items drop one.
- Missing original-client items retain their no-drop probability; no rerolls or
  invented replacements. Conflicting duplicate source keys retain the first row.
- Pickup validates owner, zone, life, distance, stack/capacity, weight and coins
  atomically. Replays/full-bag failures preserve the bundle.

Bundles are memory state and disappear on daemon restart. Exact nonempty-bundle
expiry is unrecovered; do not invent a timer. Party distribution is described in [social systems](social.md).

### Suppression quest loot repair

The supplied1453 lunar1453.bak, full backup position2, has empty K_MONSTER_ITEM
rows for7005/7007/7040, missing7006/7008 rows, and similarly incomplete7010..7014.
SQLite correctly imported those omissions; this was not a random-roll or client
item-filter bug. The supplementary2086 export uses newer810418000 drops and is
not suitable for the original1453 suppression quests.

The suppression loot repair (now a world-template migration) is not a
startup grant. It validates original client items, quest exchanges94/98 and
zone/prototype/drop links. Normal zone82 mobs7005/7006/7007/7009/7040 drop
Certificate of Hunting910138000; Grape Ripper7008 drops910135000. Zone83 mobs
7010/7011/7012/7014 drop910137000; Patos's messenger7013 drops910136000.
Each certificate occupies direct slot2 with chance10000. This guaranteed local
repair uses the existing1453 certificate-drop pattern (7000/7001) to unblock
progress; the missing monsters' exact retail rates have not been recovered.
Gates do not receive loot, and no certificate is inserted into a character at
startup or on script execution. Normal corpse ownership/pickup rules apply.

The owner approved estimated old defense-armor drops after the empty source
tables were confirmed. [Kalais' first-person MSS guide](https://ko.kalais.net/mss.php)
reports tier5/chitin for MSS II and tier1 for MSS III, all at+1, with dagger
helmets, club pauldrons, sword gloves, axe pads and spear boots. Original1453
ItemOrg and Item_Ext13..17 verify all40 selected class/part variants: suffix541,
helmet/boots defense3 and other parts5. No item stats or client assets are edited.

The guide's aggregate and per-defense estimates are not mathematically
consistent enough to recover a complete table. The approved local approximation
uses independent slot0 mage/priest and slot1 warrior/rogue pools at150/10000 and
100/10000. Each pool contains30 entries; each of its two classes has helmet1,
boots2, pauldron3, pads4 and gloves5 entries. Any armor drops on2.485percent of
kills (expected0.025armor per kill), with a0.015percent chance of two armors.
Any-class dagger helmets are approximately0.1666percent of kills. Class bias
and exact part weights are local choices preserving the guide's qualitative
rarity order, not measured retail probabilities. These pools apply to regular
suppression mobs; bosses receive their quest certificate only.

Group IDs82001/82002/83001/83002 are reserved for this repair. Imports refuse
collisions with nonempty unrelated rules/groups and preserve all other loot,
coins, spawns, characters and quest progress. Rates can be selected for an empty
installation using --light-rate/--heavy-rate; changing existing rates requires
explicit review rather than silently replacing customized data.

## Travel and scripts

### Treasure chests (Operator Moira)

`[Operator] Moira` (16047, type 29) stands in Moradon at 318,430 (imported 1453
spawn). Her greeting (helper 4040, event 240) opens the native quest list;
helper 4041 (event 280) trades Blue/Green Treasure Chests and helper 9857
(event 500) the Red (Crimson) one. Known 1453 behavior: the script rolls one of
the chest's twenty `ITEM_EXCHANGE` rows uniformly (`RollDice(UID,19)` is
inclusive), then `RunExchange` grants one prize by the row's `bRandomFlag` 101
weights (out of 10000; unfilled weight falls to the first prize).

| Chest | Item | Rows | Prize weights per row |
| --- | --- | --- | --- |
| Blue (FT 60-80) | 379156000 | 410-429 | 15/15/20/25/25 % |
| Green (FT 45-59) | 379155000 | 430-449 | 25/25/20/25/5 % |
| Red (BDW win) | 379154000 | 2200-2219 | 25/30/15/29/1 % |

Each row lists two +1 weapons, two +1 pauldrons and a unique weapon (for
example row 410: Mirage Dagger, Chitin Armor/Shell Pauldron, Shard, Dark Vane).
Rows 426/446/2216 shift the weights slightly and list a Gold Bar (379068000)
at weight 1/1/0. The menu script is built in
(`chests.rs`); the later supplementary file's full-bag dialog 8898 is absent
from the original client, so a full bag shows 1453 talk 4645 and keeps the
chest. The chest check, consumption of exactly one chest, prize and bag
refresh commit in one transaction.

The Jewel of the Abyss trade (helper 4133, event 300) takes one Abyss Gem
(379106000) for a weighted prize of one of the sixty 1453 rows 2001-2060 (weights
0.1/0.5/5/20/74.4 %: a +1 weapon, its other grade, two +1 pauldrons and a potion
or scroll; rows ending in 9/0 swap the weapons for Gold/Silver Bars and upgrade
scrolls). No 1453 script survives; events 300/301 and talks 4141 (question) and
4142 (no gem) follow the later supplementary script, with the roll clamped to the
rows 1453 has. Confirmations are type-2 choices (the native type-4 quest dialog
sends no reply without a valid quest flag).

The lottery trade (quest 448, helper 4427, event 400) works the same way: one
Lotto ticket (379095000, a 1453 monster drop) for a weighted prize of one of the
twenty 1453 rows 2070-2089 (same 0.1/0.5/5/20/74.4 % split: two +1 weapons,
two +1 pauldrons and a potion or scroll; rows 2078/2088 and 2079/2089 swap the
weapons for a Gold Bar at 0.01 % or a Silver Bar and blessed scrolls). Events
400/401 and talks 4665 (question) and 4664 (no ticket) follow the later
supplementary script, whose own exchange rows are replaced by the 1453 ones;
all talks exist in the 1453 client.

### Item exchange inventory

Every `ITEM_EXCHANGE` row in the 1453 table is reached through one of these
paths; all reachable ones are implemented.

| Path | Rows | Status |
| --- | --- | --- |
| Quest/NPC Lua `RunExchange`, `RunCountExchange`, `RunSelectExchange`, `RunQuestExchange` (flags 0, 10, 11, 12) | quests, Heppa class crafting 601-620, holy water, Water of Favors | Done in `npc_scripts.rs`; rows are validated and committed with the bag, Noah and quest state |
| Chaotic Generator fragments, native 5B/4-5 (flag 101) | 1000000001-1000000357 | Done (`chaotic.rs`) |
| Moira chests, Abyss Gem, lottery (flag 101) | 410-449, 2001-2060, 2070-2089, 2200-2219 | Done (`chests.rs`) |
| Hemes Valkyrie costumes and name services | 1060/1061 and Peddler menu | Done (`hemes.rs`) |
| Generic special exchange, native 5B/0B (flag 102) | none | Not reachable: the 1453 table has no flag-102 row and the native client has no sender for subcode 11 (it sends 5B/1, 2, 3, 5, 6, 7, 8). Forged requests are refused without changes (regression test) |
| 5B/6 | - | Sent by the pet quest window, not an exchange; refused |
| Pet egg/Kaul levelling 10000-10029 | 30 | Pet system, no NPC; not an exchange window |
| Character Seal Scroll 11001 | 1 | Tracked by ITEM-06 |
| Christmas ornaments 1062-1079, Valentine chocolate 2325-2331, 2100-2119, 2300-2319, talisman duplicates 101-107 | 80+ | No 1453 NPC, script or talk text reaches them; several origin or reward items are absent from the 1453 item table |

### Chaotic Generator and Hemes

The imported Moradon603/type162 Chaotic Generator opens native5B/4 with its
instance ID;5B/5 exchanges one owned fragment389160000..389166000. The original
request is9bytes: opcode/subcode, NPC:u16, fragment:u32, selected bag slot:u8.
Native004B4106..004B4130 and a captured slot5 request confirm the final byte;
the supplied primary C++ reader ignores it, which previously led to an incorrect
8-byte server guard. Validate the selected slot's ID/count and decrement that
exact stack, including when another identical fragment exists earlier in the
bag. Never substitute the first matching stack. The result echoes the actual
source position; malformed/trailing requests and empty/foreign slots fail without
mutation. Opening a
nearby generator, living/entered state, exact packet length, supported item,
inventory capacity and weight are validated. Payment and one original-table
reward commit together. Missing inputs, a foreign/distant NPC, full inventory,
invalid reward data or SQLite failure leave all items unchanged. A final fragment
may free its own slot. Known 1453 order per request: a count change for the
fragment slot (real fragment ID, remaining count and durability; count 0 when
emptied, never ID 0) so the client keeps the rest of a stack (durability 0 when emptied), then
weight, then a separate count change for the reward (flag 100 only when its slot
was empty, 0 with the merged total otherwise), weight, the native result and the
object effect. Repeated requests each require a
remaining fragment. For countable rewards, fill the first matching stack below
9999 before choosing an empty slot, even when consuming the last fragment frees
an earlier slot. This follows primary1453 User.cpp::FindSlotForItem/GiveItem;
equipment is never merged and a full stack remains unchanged. The result's
destination is the actual updated stack, not the primary BifrostPieceProcess's
premature GetEmptySlot result. Regression coverage includes final/nonfinal
fragments, full/near-full stacks, existing durability and nonstackable equipment.
Anvil/reverse-upgrade paths remain separate.

The primary ITEM_EXCHANGE101 rows contain one weighted reward each; all rows
for each of the seven fragments sum to10000. These complete per-fragment weights
are sampled directly, preserving every imported item and count-as-weight. Counts
are not quantities: success gives one item. The supplied1453 BifrostPieceProcess
instead selects a row uniformly before an underfilled per-row weight array,
which effectively flattens different row weights. The direct10000-weight draw
corrects that inconsistency rather than claiming the custom C++ RNG is retail.
Native open/result/object9 effect layouts follow NPCHandler::NpcEvent,
User::SendAnvilRequest and UpgradeHandler::BifrostPieceProcess. Socket/SQLite
tests cover every fragment pool, native frames, slot reuse, replay after the
last fragment, distance, capacity and forced transaction failure. A regression
replays the exact captured9-byte request with duplicate stacks, validates source5
payment and rejects missing/trailing bytes, slot28, an empty slot and an item-ID
mismatch without changing either stack.

Peddler16085/type132 now uses a bounded1453-compatible menu in hemes.rs.
The supplementary16085_Hamus.lua root menu references later labels2013/2014/
2022/2015/40645/4130/4404/8656, all absent from original Quest_Menu_us.tbl.
The replacement exposes the verified Valkyrie Armor/Helmet labels4286/4287,
four bonus choices each, original English confirmation dialogs, Back and Close.
One owned armor800180000 or helmet800170000 certificate is exchanged for the
source variants508011441..444 or508013318..321. Existing Lua transaction,
proximity/offered-choice/replay, weight/capacity and icon updates are retained.
All eight output item/extension rows exist in the original client. The later
Lua's timed30-day grants are deliberately not used: the owner requires permanent
costumes. The eight redeemed Valkyrie variants now equip in the native auxiliary
helmet/armour slots, persist per character in character_costumes and reload on
login. Ordinary equipment remains separate. Owned single items can swap with a
matching costume or return to inventory; unequip into the bag before deleting.
Bag changes, costume changes and clamped vitals commit together before success;
failed ownership/slot/eligibility checks or SQLite errors leave them unchanged.

| Choice | Armour508011441..444 | Helmet508013318..321 |
| --- | --- | --- |
| HP | +200 | +100 |
| Defence | +30 | +20 |
| Monster EXP | +4% | +2% |
| Monster Noah | +6% | +3% |

One choice applies per piece; the two pieces stack additively. Only equipped
costumes contribute. HP/defence enter effective attributes before percentage
buffs/passives; equipping does not heal and removing HP equipment clamps current
HP. Costume durability does not wear through ordinary armour/weapon combat.
EXP applies to positive monster credit after damage/party/level sharing; quest
bonus rewards and NP remain unchanged. Noah applies once to monster coin pickup,
per recipient after party splitting, with existing ownership and wallet caps.
Bank transfers, sales and quest coins do not acquire this bonus.

Evidence: original English Quest_Talk4903..4910 provides the exact bonus values,
and ItemOrg/Item_Ext13/15 supplies the eight IDs and attachment105/107. Native
004BE6FF..004BE89D emits1F directions7/8;004C1540 accepts slots1/4 and original
004C0727 accepts universal costume race20. Native006A0F43..006A1042 loads the two
auxiliary login records. Other-player appearance006A443D..006A44B4 reads upper/
hair costume records after ordinary equipment, followed by zone. Open-KO1298
ordinary inventory has no matching costume lifecycle; supplied1453 ItemHandler
corroborates directions/slots and User::ApplySetItemBonuses corroborates additive
HP/AC/XP/coin handling. Its later extra costume/bag slots are not imported.

Future owner-controlled change: timed costumes are deferred. Keep existing items
permanent unless the owner explicitly requests conversion. A timed implementation
must define activation versus acquisition time, add per-instance expiry metadata
that survives inventory/bank moves, verify native timer fields, expire bonuses/
appearance atomically online and on login, and migrate existing permanent items
under an explicit policy. No hidden30-day timer or inactive timed-mode switch is
present. Other later Peddler services remain outside this bounded implementation.

KC Hemes27011 references27011_KC.lua, which is absent from the supplied packages (a greeting-only script covers the rule).
The owner prefers existing Power-Up Store access over adding a KC economy.
Its local service therefore opens the already supported Sundries255000 catalog,
with existing coin prices and atomic shop transactions. No cash balance, unlimited
item grant, new price list or external purchase flow is added. The NPC's imported
appearance/location remain intact; only its runtime service kind/group is adapted.

### Zone rule table

`crates/reko-server/src/zone_rules.rs` is the single static rule table (known 1453
server zone attributes; Open-KO agrees). Travel (`travel.rs` gates and map
events), PvP hostility/safe areas/kill NP, death XP loss, trade and party
across nations, the town scroll, login relocation and the native `0x5e` zone
ability packet all read it. Event runtime gates (BDW, Lunar War, Forgotten
Temple, Castle Siege) stay authoritative; war and event zones skip the static
level check. Unlisted zones get the 1453 default (PvP ability, no flags).

| Zone | PvP | Trade/talk other nation | Level | Entry | Notes |
| --- | --- | --- | --- | --- | --- |
| 1, 2 | other nation only while invaded | no/no | 25+ (owner decision; 1453: 30+) | own nation, or invaded | safe areas; relog gated |
| 11, 12 | other nation | no/no | 60+ | own nation | |
| 21 | none | yes/yes | any | open | cross-nation party |
| 30 Delos | siege: other clans (runtime) | yes/yes | 30+ | open (siege gate) | no XP loss; ability follows siege state |
| 31 | other nation | no/no | 35+ | open | no XP loss, safe areas |
| 32-34 | other nation | no/yes | 30+ | open | no NP |
| 48 | everyone but party/clan | no/yes | any | arena controller | no NP, no XP loss, safe areas |
| 51-53 | none | yes/yes | any | open | no town scroll |
| 54 | other nation | no/yes | any | open | no NP, no town scroll |
| 55 | none | yes/yes | any | temple | cross-nation party, relog home, no XP loss |
| 61-66, 69 | other nation | no/no | war (63: 35-59) | war gate | no XP loss |
| 71 | other nation | no/no | 35+, NP>0 | open | kill NP +64/-50 |
| 72 | other nation | no/no | 35-59, NP>0 | open | kill NP +32/-25 |
| 75, 87, 93, 94 | other nation | no/yes (87 no) | 70+ for 75/87 | event | not in the 1453 client list |
| 81-83, 91 | none | no/no | any | event | |
| 84 BDW | same fighting room, other nation | no/no | 70+ | BDW controller | kill NP +16/-12, relog home, no town scroll |
| 85 | runtime | no/no | any | event | no XP loss |
| 92 | other nation | no/no | any | event | |

Open differences: war-open refusals for 71/72 are the war `lockout` list; talk
flags are enforced by the client from the ability packet (the server relays
chat in the zone regardless).

### Town and zone gates

Login and cross-zone loading send the destination's native zone ability
packet `5E/1`. Moradon uses neutral NPCs and permits cross-nation trade and
chat. The client can select an opposite-nation NPC without opening its service
if it still has the previous map's hostility setting. The server refreshes
this setting before sending the destination's NPCs. The ability flags follow
the supplied1453 `SetZoneAbilityChange` and map rules. The exception is the chat flag,
which is on in every zone (owner rule): without it the client scrambles shouts, nearby
chat and failed-upgrade notices that do not come from the reader's own nation.

Town via menu and `/town` share source eligibility and persisted travel.
Clickable nation gates use historical SMD warp data; Eslant walkthrough triggers
combine source EVENT actions with terrain tiles. Test movement crossing a trigger
as well as stationary endpoints. Death returns to the saved bind point or the
source town and clears relevant effects; death experience is described in
[progression](quests-progression.md#death-experience-and-resurrection).

### Bind points

`WIZ_OBJECT_EVENT` (`33`, object index u16, NPC u16) on a K_OBJECTPOS type0
bind object (type7 behaves the same) within 10m saves it per character
(`character_binds`) and answers `33 type 1`; an object of the other nation
(`Belong` not 0 or the player's nation) answers `33 type 0`. Known 1453 `Regene`
respawns at a saved bind of the current zone when the object is alive
(`byLife` 1), never in Delos, otherwise at the town start. Any zone change clears
the bind. Gate and Escape (MAGIC_TYPE8 warp type 1) send each recipient to
their own saved bind point under the same rules, otherwise to the zone's town
start (known 1453 behavior).

### Object events (gates, levers, warps)

The native client sends `WIZ_OBJECT_EVENT` `[0x33, index:u16, npc:u16]` for any
clickable map object; `index` is the `K_OBJECTPOS` index. Replies and state:

| Type | Object | Status |
| --- | --- | --- |
| 0, 7 | Bind stone / remove bind | Works: `33 type 1\|0` (see above). |
| 1 | Gate NPC (type 50) and prison gate (52) | Loaded for Delos, Bifrost and war zones 61-63; a click replays `33 01 01 npc open`. Prison gates cycle in war ([events](events.md#lunar-war-and-dark-lunar-war-zones-61-64)). |
| 3 | Lever NPC (type 55) | `object_events.rs`: flips itself and its control gate, broadcasts `33 03 01 npc state` (lever) and `33 01 01 npc state` (gate) to everyone who sees them. |
| 5 | Warp gate | `travel.rs`; destinations exist only where warp data does (Moradon, Eslant, Delos, Colony/Ardream); war-zone warp objects (61-64, 69, 81-83) have none and answer `33 05 00`. |
| 6 | Barricade | Never an NPC in the known 1453 server; not loaded. |
| 8 | Anvil | `upgrading.rs`. |
| 9 | Delos artifact | Siege code ([events](events.md#castle-siege-war-delos-zone-30)). |
| 2, 4 | Gate2, flag lever | No such object in the 1453 object data; not implemented. |

Gate and lever state is a `u8` (1 open, 0 closed). Initial state is the table
`Status` (1 for every gate in these zones, so doors start open); spawn packets and
late joiners carry the current state. The client reads past the end of a short
object reply, so a refused lever click only gets a type-7 notice. Lever rules
(known 1453 server): the lever's `Belong` nation (0 neutral) must match the
player; in Delos only the chief of the castle-owning clan, during the siege.
Zones 61-64 also need their war running. Not copied: the 1453 server requires
the war captain rank (see [events](events.md#lunar-war-and-dark-lunar-war-zones-61-64))
and refuses neutral levers outside Delos; RE-KO keeps levers open to any
player of the lever's nation and neutral levers serve both nations, so small
sessions without a clan chief can still open the doors. Administrators may pull any lever. Zone 81 gates
(Status 0, no lever) and Snow War zone 69 objects are not loaded. The older
`K_OBJECTEVENT` table (a flag lever in zone 1) is not part of the imported
object data.

The mage travel migration supplies bounded missing travel rules. Legacy
Colony Zone destination201 is normalized to original1453 zone71 while keeping
the historical name, fee and coordinates. Missing Delos30 groups301..305 come
from Open-KO `siege_0722.smd`, including nation-specific old Moradon exits and
the Abyss32 entrance. Colony Zone's711/712 return groups reuse historical
`freezone_1217.smd`, with IDs adapted from2011/2012 groups. Newer Moradon return
coordinates are not copied into the old client layout.

Ardream72 exists in original Zones.tbl as FreeZone_a and has nation gate objects,
but the supplied1453 backup omits its START_POSITION, population and warp routes.
Incoming routes/fees use supplementary `karus2004.smd`, `elmo2004.smd` and
`moradon_0826.smd` records whose Ardream destinations match the original nation
gate geometry. Supplementary `freezone_a.smd` supplies exit groups721/722; its
Moradon coordinates are replaced by the compatible historical Delos exits.
The explicit town fallback uses the incoming nation destinations(843,140) and
(190,897), with provenance distinguishing this adaptation from primary1453 data.
Original GTD extents validate outdoor endpoints.

The combat-zone migration separately supplies the absent Ardream population:
379 monsters and63 NPCs/towers. Its supplementary2086 K_NPCPOS centers, counts,
directions and timers are adapted to original1453 FreeZone_a terrain, not claimed
as a recovered retail1453 spawn layout. Monster spawn ranges use the supplied
iRange as a square around each center; stationary NPCs keep exact centers.
All bounds and appearances are checked against the original client. Every
monster uses an existing primary1453 MONSTER_TEMPLATE, AI and loot rule rather
than importing newer combat/reward statistics. Treant8851/Ancient8854 map by
matching name to primary5401/5301; towers31403..31406 map to primary5300/5310/
5400/5410 with the same model, nation and level. The absent Zamed24425 static
NPC template comes from the supplementary package and uses its original-client
appearance; its quest implementation remains separate. Later Chaos Stones,
rental booths and the Ardream event monument (seven instances) are excluded.
Potion, sundries, storage and tower visibility at both towns and live monster
streaming are covered by socket tests. This is bounded population restoration,
not a claim of complete tower combat, PvP or all Ardream quest/event controllers.

The migration is idempotent and changes only population, population conditions,
boss pools/members and the Bifrost policy rule.

Gate menus show both combat zones; selection requires level35+, positive NP,
and a maximum of59 for Ardream. Administrative characters bypass those entry
limits, matching supplied1453 CharacterMovementHandler::CanChangeZone. Fees and
position changes commit atomically after proximity/nation/offered-ID checks;
replayed selections cannot charge again. Full PvP, war closures and siege
controllers remain separate. The repair preserves all unrelated rule records,
character tables, loot, items and quest data and refuses occupied destination
slots instead of silently overwriting custom routes. It is idempotent.

NPC script execution validates identity, proximity, life, nation, class, helper,
quest state and server-offered choices. The restricted Lua bridge exposes only
supported queries/actions, with4MiB and200000-instruction limits. Unsupported
actions roll back all item/coin/quest changes. Ordinary quests use1453 database
requirements/rewards; supplementary Lua is not authority for newer rewards.
Opening dialogs does not establish every specialist NPC service is implemented.

### Bifrost gate and return

Colony Zone's imported NPC602/type150 uses QUEST_HELPER4260 and the supplied
`602_Bifmove.lua` menu. Its CheckBeefRoastVictory and ZoneChange bindings are
enabled only for that validated nearby gate. `16094_Asan.lua`/helper4243 gets
the same bounded travel binding for the two imported Bifrost return gatekeepers.
NPC identity, zone, life, proximity, script filename and offered choice are
revalidated on every reply; travel commits before the zone-change packet and
clears the dialog, preventing replay. Frozen characters cannot travel.

The explicit current owner requirement is **always open to both nations**.
`world_reference_rules/BIFROST_ACCESS/31` stores `mode=always_open`; the scoped
victory query returns3 only in that mode. Missing/unknown policy fails closed.
Entry coordinates(78,730)/(245,950) match the primary START_POSITION row and
supplementary Lua. Asan retains the source's level30 branch: lower levels return
to their home castle, otherwise to nation-specific Colony Zone center positions.
Natural bots use it once a day (see
[the bots' outing](social.md#natural-bots)). No items, coins or quest state are charged. Cross-zone population waits for
the existing client loading handshake. Original models, spawn data and loot
inside Bifrost are unchanged.
The supplementary Asan dialog959 is absent from the original1453 talk table;
only that scoped prompt maps to original English4071, "Do you want to leave?".
Entry talk4470/4471 and menu4200/4199, and exit menu4071/4072 exist in the
original tables. No original client text or assets are modified.

The seven Chamber transport scrolls warp inside Bifrost to the boss chambers (owner decision, see [item skills](skills-combat.md)).

The always-open policy is a local override, not an implemented scheduled event.
**When the owner asks to switch to monument/event operation, implement and test
the event controller before changing this rule.** Setting `mode=event` today
closes entry; it does not activate an event scheduler. Keep Asan exit available
when entry closes. The supplied1453 GameServer EventHandler::BifrostProcess and
GameServerDlg::Timer_BifrostTime describe monument victory, the two-hour winning
nation window and the other nation's final hour, but that timer thread is
commented out in the supplied package. Exact retail1453 schedule remains
unverified. The owner's future chat instruction authorizes a subsequent change;
no new in-game event administration command is currently claimed.

### Abyss Dungeon teleporters

The37 imported NPC7001/type28 instances in zones32/33/34 use the shared
`7001_dungeun.lua` script through QUEST_HELPER4056. They are not object warp
gates, so adding HISTORICAL_WARP rows does not repair them. The script requires
GetEventTrigger, ZoneChange, ZoneChangeParty and RobAllItemParty; these bindings
are now enabled only for that Abyss script and matching living, nearby NPCs.
Other NPC scripts retain their existing restricted action set.

`abyss.rs` resolves the clicked instance's persisted TrapNumber through the
primary1453 EVENT_TRIGGER table. The source ranges are40001..40020 for
Desperation Abyss32,42001..42016 for Hell Abyss33, and43601 for Dragon Cave34.
Missing, ambiguous, disabled or wrong-zone trigger records fail before script
execution. No runtime data import, quest rewrite or spawn relocation is needed.
The existing100 trigger rules were compared to the supplied1453 backup and match.

Same-zone script and queued party transfers send destination NPC/monster details
and the region ID list immediately after the warp, without waiting for movement.
Cross-zone population still waits for the existing zone-load handshake. This
matches the primary1453 Warp's NpcInOutForMe and older Open-KO Warp's
RegionNpcInfoForMe ordering; socket regression checks both arrival paths.

The supplied supplementary Lua defines forward/back floor coordinates, Delos
exit, Hell entry, four shortcut keys and the Marble of the Dragon connection.
These destinations align with imported primary1453 teleporter positions, and
the corresponding menu/talk IDs exist in the original1453 English client tables.
Travel is limited to zones30/32/33/34 and requires a configured destination
within30m of its source floor teleporter (or the Delos start). No client-supplied
coordinates or direct event IDs are accepted. Menu choices, NPC proximity and
filename are revalidated on every reply; travel clears the dialog context.

Required keys are retained:379080000 for the script's locked floor transitions,
379081000..379084000 for shortcuts,379111000 for Hell entry and389200000 for
Dragon Cave. The script's distinction between caller-only and per-party-member
key charges is preserved. Party inventory removals and all destination saves
commit in the same SQLite transaction; a missing key rolls back everyone.
This also fixes the supplied Lua's unchecked false return from RobAllItemParty:
failed party payment must not permit a free transfer. Remote inventory counts
and transfers are queued only after commit, using existing social delivery.

Local party safety requires every online party member to be alive, unfrozen,
in the same zone and within50m of the caller, without a pending transfer.
The primary C++ ZoneChangeParty instead iterates all online members regardless
of location; the local guard prevents pulling distant players or charging their
keys across unrelated zones. Solo travel remains available. Source shortcut
labels and coordinates are retained rather than inventing additional floors;
exact retail reconciliation of the18th-floor label in the16-floor Hell layout
is unresolved.

References: supplied1453 GameServer/User.cpp::GetEventTrigger,
ItemHandler.cpp::RobAllItemParty, CharacterMovementHandler.cpp::ZoneChangeParty,
QUEST_HELPER/EVENT_TRIGGER/K_NPCPOS; original Quest_Menu_us/Quest_Talk_us tables;
supplementary Quests/7001_dungeun.lua. Older Open-KO User::ClientEvent corroborates
type28 plus TrapNumber event dispatch. Socket/SQLite regressions exercise all37
menus,34 forward transitions, missing keys, shortcuts, back/exit, Hell/Dragon
connections, wrong-zone trigger rejection, party rollback and replay refusal.

Wolf-family loot audit: supplied1453 group180 is shared by500/501/502/550/551/552
Werewolf/Lycan/Loup-garou prototypes in the existing Moradon/home-zone spawns.
The source group has30 entries and a10percent group roll. Two-Handed Sword(+8)
125310048, Bow(+8)160100048 and Burning Wood Staff(+8)180110508 each occupy one
entry (1/300 per kill); Panic Maul(+8)140210048 occupies two (1/150). Original
client base/extensions validate all four, including the staff's508 extension.
The imported pool matches the supplied source; no rate or drop-table repair is
needed. These are reference-package rates, not a claim about every retail server.
