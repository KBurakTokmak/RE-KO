# Quests, rewards and progression

Ordinary kind1 quests use imported1453 QUEST_HELPER, ITEM_EXCHANGE and
QUEST_MONSTER requirements/rewards. States are0/unset,1/accepted,2/completed,
3/ready and4/abandoned. NPC menus and reward choices are scoped to offered
actions. Rewards, costs, items and progression commit atomically; replaying a
completed menu cannot pay again. Specialist quests remain partial.

The native client can send a passive `64 03 helper:u32` query immediately after
login for an NPC outside interaction range. The server logs and refuses it
without a chat warning or state change. Explicit quest actions and other errors
retain their normal feedback; no distance or quest validation is bypassed.

Natural bots (not accounts) take and finish a subset of these quests from the same
tables; see the quests entry of the [natural bot notes](social.md).

## Capital quest lists

Luferson's Melverick (24427) and Shymer (24435), and El Morad's Zalk (14427)
and Clark (14435), open the native quest list through their imported 1453
greeting event 165. The later Lua scripts use a different greeting event.
When the client selects a status-255 list entry, the server resolves it to
the matching eligible 1453 offer and uses the standard quest acceptance and
reward handlers. The guards' ordinary offers begin at level 18 and the
merchants' at level 31, subject to the imported experience requirements.

The original client and supplied server both mark rogue exchanges 841
(Melverick) and 845 (Zalk) as type 12. The turn-in opens a native reward
selection dialog (SelectMsg mode 5) for one Kukry +2 or one Crossbow +2.
Ordinary fixed-reward turn-ins retain mode 4.

Verca and Telson's Shadow Seeker Hunts are quests 813 and 814 in the
original helper and exchange tables. Each requires 20 kills of prototypes
503 or 553. The list entries resolve to the class-specific offers. Rogues
choose one Cleaver +3 or Horn Crossbow +3 (exchanges 889 and 893). The other
classes receive their fixed weapon rewards. The original client replies with
the selected reward's menu index in mode 5, including index 1 for the second
weapon. The server offers one action per valid reward slot.

The Skeleton Knight Hunts (835 and 836) require 30 kills. Priest exchanges
1028 and 1032 list Royal Knight Pad (285002292). The item exists in the
supplied 1453 server ITEM export, but the original English client's
`Item_Ext_14_us.tbl` lacks extension 292. With that client catalog, the
owner-approved reward is Priest Chitin Armor Pads +1 (285002001) and the
dialog displays its name in a private chat message. The original item
remains the reward when its extension is present.

## Quest journal commands

In All chat, type `cmd quests` (or `cmd quests 2` for the next page) to privately
list this character's accepted/ready quests, eight per page. `cmd quest <ID>` shows
the original Quest_guide_us.tbl title/accepted description and independent
monster counters. The guide row comes from the client Quest_Helper_us.tbl
guide column (16) for the character's class and nation; guide IDs are not quest
flags. Quests without a matching guide title retain their numeric
ID. Completed, abandoned and internal32000+ flags are excluded.

`cmd questcancel <ID>` abandons an active ordinary quest using the same native
helper cancellation handler, ownership/class/nation validation and persisted
counter reset as the client. Completed quests cannot be reset this way.
Suppression-zone return behavior below applies equally to this command.
Only the selected quest's counters change. Commands and replies are private,
available to ordinary players, and accept an optional leading slash. Use plain
commands if the native client intercepts an unknown slash command.

This extends server access to concurrent quests; it does not add a new client
window. Open-KO's native Quest tab is disabled and its Q binding is GM movement,
so it is not a verified1453 journal shortcut. Clan promotion is a separate
clerk service described in [social systems](social.md).

## Concurrent objectives

The server supports **40 accepted/ready quests**, excluding completed, abandoned
and internal32000+ flags. This is the owner's requested local capacity, not a
proven retail1453 limit. Supplied1453 has one active monster quest and a separate
200-record serialized quest limit; older Open-KO has100saved records.

`character_quest_kills` keys counts by account, slot, quest and group1..4. First
creation migrates the old shared32001..4 counts to the previously selected
active monster quest once, transactionally. Historical reserved rows no longer
drive live counters. Accepting another quest cannot overwrite existing counts;
completion, abandonment and reaccept reset only that quest. Each kill advances
all matching accepted quests independently up to their source requirements.

Kill credit and monster XP wait in memory (`World.quest_kills`/`experience`)
until the owner's session tick saves them, about once a second. A failed save
is requeued and retried (at most 256 pending per character, oldest dropped).
Logout applies the character's pending XP and kills before the final save. Kills
credited to an offline character (for example a damage-over-time kill after
logout) are written straight to its save by a once-a-second pass; offline XP is
dropped, as 1453 gives XP only to players present near the kill. Remaining
window: a crash or restart within that second of a kill loses its credit.

The native client has one counter context. Select each changed quest using
640901 with its previous counts, then640902 for its increment. NPC dialogs
select the viewed quest; login selects the first active monster quest. Server
progress remains independent across all40 even though this native context is
singular. The owner confirmed multiple quest acceptance works in-game.

Native item checks005F4A10 compare actual bag/wallet requirements and issue
6404/helper when ready or640C/helper when items are lost. Native005F50E0 requests
kill completion readiness. Validate owned persisted objectives remotely and
transition1<->3 without granting rewards, consuming items or opening dialogs.
Reward claims still require normal NPC interaction. Unchanged readiness emits
nothing; appending completed-count snapshots here creates a native callback loop.

Wallet notifications use4A/direction/delta/balance immediately after commit.
Quest XP uses1A00/current XP. Native chat output is conditional: a missing chat
line alone is not proof of a missing reward. The reported Bulcan500XP reward
was verified against client/imported exchange, live packet and saved XP; no
regrant was necessary.

## Monster Suppression Squad entry

Captain Fargo21510 and the matching11510 captain use imported quest603/605
helpers and exchanges. Acceptance commits the active quest and saved destination
in one transaction, then starts the existing27 zone-loading handshake. Incomplete
active quests offer entry again; turn-in still checks the source exchange and
can pay only once. Helper state selection preserves the quest's class/nation.

The supplied1453 rogue exchange95 has bRandomFlag11 and awards both Crossbow
168110045 and Cleaver111010045, one each. Source GameServer/ItemHandler.cpp
RunExchange treats11 as an all-rewards bundle, not a choice. Consuming three
910138000 and one910135000 and completing603 therefore delivers both weapons;
do not regrant/reset a completed quest merely because a choice window was
expected. Exchange12 selection is a separate existing path. Quest item updates
now clear replaced IDs before creating reward icons and mark received items
for native notifications; see [inventory protocol](protocol.md).

Quest603 enters zone82 at202,199, corroborated by supplementary21510_Hwargo.lua
event6095 and the original map's Grape Ripper population. Quest605 enters zone83
at its imported START_POSITION, with the matching Patos messenger population.
No new monsters, quest items or rewards are synthesized. Original1453 talk/menu
IDs and existing inventory capacity/weight checks remain in use.

The owner explicitly allows solo entry. This path transfers the interacting
character; coordinated party-wide transfers are separate. Cancelling603/605
inside their respective zones atomically abandons that quest and saves the
nation's imported home-town position before returning through the same loading
handshake. Supplied1453 QuestHandler::QuestV2PacketProcess case5 corroborates
returning players from suppression zones on cancellation. Other quests and
their independent counters remain intact.

The suppression loot repair supplies the missing certificates through ordinary
corpse bundles, including Grape Ripper's Certificate and the zone83 equivalents.
It does not grant quest completion, change exchanges/rewards or refund cancelled
progress. See [loot evidence and estimated armor rates](world-services.md#suppression-quest-loot-repair).

## Suppression exits and boss completion

The original K_OBJECTPOS portals have groups821/822 in zone82 and831/832 in
zone83, scoped to Karus/El Morad. When no historical warp destination exists,
those exact portals offer a free return to the nation's imported START_POSITION.
Existing native gate-list/selection and27 loading packets retain distance,
nation, offered-ID and persistence checks. Supplementary Map/Map SMD files send
players to newer Moradon815,539 for1000Noah; those mismatched destinations are
not copied. Other zones and existing warp records retain their current behavior.

Natural Grape Ripper7008 and Patos's messenger7013 deaths start a shared-zone
60-second loot grace period. English private-chat countdown notices appear on
entry/reconnect, every10seconds and the last5seconds. This is an explicit local
duration; the exact original1453 completion delay/native timer window is not
established. No unverified event-window packets are sent. Direct and periodic
damage deaths use the same transition; repeated death checks cannot extend it,
and manually summoned copies cannot close a natural run.

At expiry each entered character in the zone saves its home position before
starting the normal zone-loading handshake. Failed saves leave the character
in place for a later retry. Loot, wallets, accepted quests and other counters
are preserved; NPC reward turn-in is still required. Early portal travel clears
the character's local notice context. Reconnecting in the same running server
uses the existing deadline. Expired shared runs refuse new clerk entry.

Destructible Gate7033/7034 deaths also emit native NPC_OUT, removing the dead
barrier immediately rather than leaving its character/collision until corpse
cleanup. The gate's imported HP and one-life regeneration policy remain intact.
These are shared populations, not party instances: one boss ends the shared
zone, and restarting the server resets its populations and completion timer.

## XP, points and starting defaults

All80 imported LEVEL_UP thresholds are checked against original
Player_experience.tbl at startup. Runtime progression caps at80. Solo monster
XP/NP uses ceil(baseReward*contributedDamage/totalDamage), followed for XP by a
second ceiling with the source level-difference multiplier:

| Monster level minus player level | XP multiplier |
| --- | --- |
| <=-14 | 20percent |
| -13..-8 | 50percent |
| -7..-2 | 80percent |
| >=-1 | 100percent |

Reward eligibility requires a living entered character in the same zone within
50m of death. Rewards are separate from loot ownership. XP carries across
thresholds; at80 it caps at that level's threshold. Level-up gives3 stat points
through60,5afterward, and2 skill points per level starting at10; stats/vitals
recalculate. Normal point allocation preserves current HP/MP on max increases.
Party XP and nearby quest kill sharing are described in [social systems](social.md).

### Gain modifiers (PROG-03)

Applied after the damage share, level modifier and party split, as in known 1453
server behavior (`rates.rs`):

- **XP:** `base * (buff% + costume%) / 100`, then the operator multiplier. The
  buff is Type 4 category 11 (`ExpPct`; default 100): Rising/Mount/Ascent
  Scrolls, Symbols and Spirit scrolls (120..200). Valkyrie costume XP bonus
  adds to it.
- **NP (monster kills):** category 15 (Amplify Scroll, 150), then the operator
  multiplier.
- **Noah (pickup, including party splits):** category 16 (Super/Hyper Noah,
  150/200) plus costume bonus, then the operator multiplier.
- **Scrolls:** categories 11/15/16 are accepted on the generic Type 4 item path
  (one per category, persist through zone travel like other item buffs).
- **Operator rates:** `op rate exp|np|coin|all <1-10>` (default 1x), stored in
  `server_rates` and loaded at startup; see [commands](admin-commands.md).
- **Party bonus:** already implemented (30% XP, 20% NP per extra member).

Owner rule: no premium. No account has premium status: `LS_LOGIN` sends
premium hours -1 (the 1453 login server's value for no premium), `WIZ_MYINFO`
ends with account status, premium type and time 0, and NPC sell-back pays
the non-premium sixth of the buy price per unit (`shops::sell_value`; a
quarter was the premium rate). Not implemented: king experience/Noah/NP
events (no king system), the PK-zone XP bonus (Ronark Land not simulated), the
PvP-kill NP buff/event multipliers (PvP NP uses its own tuned values) and
quest-reward scaling (fixed rewards are not multiplied in 1453).

## Death experience and resurrection

Known 1453 `OnDeath`/`ExpChange` behavior, implemented in `death.rs` inside the
transaction that saves the death:

| Death | Loss of the level's maximum XP |
| --- | --- |
| Monster (melee, spell or damage over time) | 5% |
| Patrol guard (NPC type12), or any monster in the enemy homeland (zone1/2) | 1% |
| Player, in the enemy homeland | 1% |
| Player elsewhere | none |

Nothing is lost below level6 or in zones30, 31, 48, 55, 61..66, 69, 75, 84, 85,
87, 93 and94 (the 1453 war-flagged zones, Forgotten Temple, Moradon arena and
Delos). Below zero XP the level drops and the remainder comes off the previous
level's maximum, repeatedly if needed. Stat and skill points stay, as in the
source; the level-up budget check keeps a regain from granting them twice. Max
HP/MP follow the new level while the victim stays dead. The victim gets native
`0x1A` (XP) or `0x1B` (level row).

Only a monster death keeps a refundable loss (`character_death_experience`),
so it survives relog. A normal respawn or leaving the zone forfeits it, as
does a later player death. Priest resurrection returns the skill's
experience-recovery share of it once, inside the resurrection transaction: the
client tooltips say 60/70/80% for the three tiers, matching the loaded
MAGIC_TYPE5 rule (the supplied 1453 database lists 10% for most tiers;
treated as operator tuning). Mage Armor reflection deaths take the player-kill
loss; deaths from PvP curses and mana drains take none yet.

Normal new characters receive20,000Noah,300NP,0monthlyNP and the configured
original+1 starter gear. The300NP insertion trigger runs at creation and never
refills spent NP on restart. Do not replay historical testing grants or change
normal defaults to match administrative fixtures.

## First job change and skill gates

At level10, [Grand Merchant] Kaishan in old Moradon464,302 offers the first job
change: quest406/exchange460, source fee3000Noah. Beginner classes1/2/3/4 map
to5/7/9/11 within their nation. Commit class, fee and completion once, preserve
earned points/items/XP, then send native3406/class:u16/player:u16 to refresh
skill UI (006C5450). Verified native menu text IDs are4064prompt,4062confirm,
4063decline,4065fee failure,4068already,4069low level,4066/4067nation success.

High-level skill gates use persisted completed quest flags
(`Skill_Magic_Main_us.tbl` column 29). Admin fixture unlocks stay separate.

## Master promotion and skill-unlock chains

Quest 408 (level 60) runs at each nation's class master: Skaki, Clarence, Drake
and Minerva (24201-24204 in Luferson, 14201-14204 in El Morad). Exchanges
461-464 take the class items. Turn-in follows known 1453 server
`PromoteUser` behavior in one transaction:

- Novice 5/7/9/11 becomes master 6/8/10/12 in the same nation.
- Base-class flag 1-4 and quest 408 are saved as completed.
- The native class packet is `34 06 class:u16 player:u16`, sent to the player
  and to visible players in the region.
- Party members receive `2F 08 player:u16 class:u16` (PARTY_CLASSCHANGE), as in
  known 1453 behavior, so party windows refresh. The first job change (406)
  sends the same update. The 1453 clan member refresh is not replicated.

The job-change (900006000) and skill (900007000) rewards are markers, as in 1453
`RunExchange`, and never enter the bag. A 408 offer needs a novice. Offers whose
exchange unlocks skills (51-54, 510-523) need a master. Quests already held
stay cancellable and completable. Master skill points
(branch 8) open after promotion.

Ingredient quests 114-118, 214-218 and 307-318 are repeatable. Each turn-in
returns the quest to the re-offer state (4), so Magic Jewel Powder (quest
118/218, exchange 41) and the stamps, nostrums and scrolls can be crafted as
often as the skill quests consume them. Supplementary 2086 scripts save state 4
for these quests. 114/214 (Armband) and 316 (Holy Water of Poison) are a local
rule: 1453 exchanges consume their products in both 408 and a skill quest.
Migration 012 reopens these quests on saves that completed them under the old
one-shot rule.

## Stat and skill reset (407)

Kaishan's helper 4070 (quest 407, level 10, any class) runs the reference
script: menu 4070, then event 408 calls the bound `SendStatSkillDistribute`,
which sends `34 01` and opens the native reset window. The server only accepts
reset requests while that NPC is within reach, and from a living character.
Quest 407 saves no state, so the service can be reused.

| Request | Reply |
| --- | --- |
| `34 05 type:u8` (1 stats, 2 skills) | `34 05 fee:u32` |
| `34 03` stat reset | `34 03 1 coins:u32 str sta dex int cha maxHp maxMp attack maxWeight freePoints` (all u16), or `34 03 code fee:u32` |
| `34 04` skill reset | `34 04 1 coins:u32 freeSkillPoints:u8`, or `34 04 code fee:u32` |

The native client (dispatch `0069C8B3`, stat reply `006B9C20`, skill reply
`006BA350`) reads these layouts. Refusal codes: 0 not enough Noah (and, for
skills, level below 10), 2 nothing to reset, 4 items equipped (stats only).
Both resets cost the known 1453 fee: `(level*2)^3.4` in single precision,
times 0.4 below level 30 and 1.5 from level 60 (10,606 Noah at 10, 46,784,200
at 80). The optional 1453 war discounts are not configured.

- **Stats:** all 14 equipment slots must be empty (cosplay slots excluded) and
  the stats must not already total 290. Stats return to the original
  `NewChrValue` row for the race and beginner class, with
  `10 + 3*(level-1) + 2*max(0, level-60)` free points. The known 1453 server
  hardcodes per-class values that swap the mage and priest rows and give
  Tuarek priests rogue values; RE-KO keeps the original table that creation
  validates against.
- **Skills:** any spent branch point (1-8, including master) is required. All
  branches clear and `(level-9)*2` free points remain.

Stats, free points, skill points, Noah and the recalculated HP/MP limits
commit in one transaction. The server then sends the native reply, the `1F`
attribute refresh and HP/MP updates. A replayed request finds nothing to reset
and charges nothing. The other `34` client requests (job-change window) are
ignored; jobs change only through quests 406 and 408.

## Native list entries and generic quest steps

The native client sends the status-255 list entry helper in `64 03`/`64 06`
(confirmed by captured requests). For every data-synthesized quest, the server
maps that entry, or a helper whose status no longer matches the save, to the
same NPC and flag helper for the saved state: offer (0/4), active (1/3) or done
(2). Other NPCs keep their reference scripts.

- **Accept-side items:** accepting quest 8 gives the Reconnaissance Order
  (1453 exchange 87 has no inputs), quest 9 the Order of seven key and quest 430
  the Book of Suffering (supplementary 2086 scripts). An item already held is
  not duplicated.
- **Exchange steps (type 3):** the seven key sentinels (416-422), the suffering
  watchers (431-437) and the Recons (137/237) use their reference scripts with the
  bound `isRoomForItem`. The level-50 chain is: accept 9, swap keys 1 to 7, then
  hand the Seventh key to Fargo or Falkwine (15,218,948 XP).
- **PvP objectives:** quests 438/439/442/443 count opposing-nation player kills
  (QUEST_MONSTER target 1 or 2 is the victim's nation; `900008000` is the
  objective). Direct and damage-over-time kills count; a DoT death credits the
  player whose effect dealt the final tick. As in known 1453 `OnDeath`, kills
  in the arena, the Chaos Dungeon (85) and Delos during the Castle Siege battle
  do not count. 1453 also skips a running snow war; RE-KO schedules none.
- **Bound script functions:** `PromoteUser` (only for the 408 helper), `isRoomForItem`,
  `CheckSkillPoint`, `SendStatSkillDistribute` (reset window, see above),
  `RunSelectExchange` (runs a fixed 1453 exchange),
  `CheckLoyalty`, and stubs for `CheckKnight` and `CheckClanGrade`.
  `GetMaxExchange` returns the summed stock of an exchange's first five inputs,
  as in 1453. `RunCountExchange(id, n)` repeats a fixed exchange as often as the
  scarcest input allows, capped by `n`, in one atomic step. 1453 moves one unit
  per input and output instead; both agree for the 1:1 holy-water exchanges.
- **Reference script typos:** Helena and Murka check exchange 162, absent from
  the imported rules, before running Water of Favors; it is read as 403 (1453 helper 4136).
  The El Morad spy saves Karus helper 4191 after the quest-63 scroll; it is read
  as 4197, the El Morad 63 ready state. Many scripts pass their dialog id to
  `CountMonsterQuestSub(UID, id, group)`; an id without a `QUEST_MONSTER` row reads
  the running helper's quest flag instead. `ShowEffect` is a cosmetic no-op.
- **Holy water (400, 410-412):** level-30+ priests brew at Helena (El Morad) or
  Murka (Karus). Healing points 30/40/50/60 unlock Water of life/love/grace/favors
  (90/180/360/720 HP). Every potion consumes one Holy water plus the matching
  Prayer; Holy water is sold by the healing-potion merchant, prayers by Sundries.
  Both direct NPC clicks and native quest-list helpers reach the same menu:
  list event 4004 maps to its original event-4000 offer. Missing material and
  capacity checks show the existing English client dialogs before confirmation;
  recipes, class/level/skill gates and transactional batch exchange remain intact.
  Confirmation consumes only the matched ingredient pairs, obeys bag capacity
  and weight, and cannot be replayed. No extra Noah fee or cooldown is added.
- **Spies (63/64):** after accepting at the councilor, the nation's spy in the
  Lunar War zones 61-63 gives the Secret Scroll and sets the ready state. The
  zones are open only during the war.
- **Rothen (423/424, zone 31):** the four Fragments of Arrogance become the key
  (helper 4245). The key and three more fragments send the party, alive and
  within 50 m, to the Lost Room at 940,186 (helper 4246). This follows the
  supplementary 2086 script; the destination is 2086-only evidence. 1453
  `ZoneChangeParty` moves members without checks; the alive, nearby and
  not-frozen rule is local, shared with the Abyss.
- **Full bag:** an accept or turn-in that cannot fit its items, or would exceed
  the weight limit, is refused with a bag-full or too-heavy message. Nothing is
  taken or given.
- **Quest 883:** the data names nonexistent prototype 1551. Its Karus twin, quest
  882, uses the spawned LICH 4551, so migration 012 corrects the target.

`quest_walkthrough_tests.rs` walks every synthesized quest variant from the
native list entry through acceptance, kills, items, turn-in, rewards and replay.
It also covers the four class chains from novice to every skill quest, crafted
only from raw drops, plus the key, suffering, reconnaissance and PvP chains.
The quests in the next section, plus 63/64 and 423/424, are walked without
seeded items: inputs are bought at RE-KO shops or looted from spawned monsters
through the real drop rules (except the sundries exclusions noted below). The tests read `reko.db` and the game data. They
fail when `REKO_GAME_DIR` is set and an input is absent, and otherwise print a
`SKIPPED` line.

## Quest content repairs and shop rule

These owner-approved local rules make resolvable quests obtainable (see the
sundries exclusions for the owner-accepted exceptions):

- **Shops:** RE-KO shops sell any item whose client `item_org` selling-group
  column matches the merchant (`shops.rs`), minus the owner exclusions below.
  The known 1453 server also refuses items whose `ITEM.SellingGroup` is 0.
- **Sundries exclusions (migration 032, owner rule):** sundries merchants (group
  255) refuse the 68 items kept as `SHOP_EXCLUDED_ITEM` reference rules (keyed
  by item ID): monster materials, quest items, jewels, the Scream/Magic
  Shield/Absolute Power/Judgment scrolls, Iron bar, Abyss items, Undying Bone
  and the Redistribution Item. Potions, prayers, class stones, coins, Silver
  bar, Transformation Gem, Firecracker, stat scrolls, enchant scrolls, arrows,
  guardians and transform scrolls stay on sale. The isolated local client hides
  them. Consequence: Black silk spool (quests 125/225, exchange 51) and Rotten
  Eye (564) have no monster drop in the 1453 data, so those turn-ins are
  unobtainable unless a drop is added (for example with the admin tool's Monster
  drops tab).
- **Ork Talisman drop (migration 033, owner rule):** Dusk Orc (level 40, drop
  table 1672) drops the Ork Talisman 379277000 that the level 41 quest 569
  (exchange 547) needs, at 25%, instead of the same-named 910021000 that
  nothing uses. Orc Watcher and Lard Orc keep 910021000.
- **Armour tier cap (migration 028, owner rule):** NPC shops refuse every item
  family listed as a `SHOP_EXCLUDED_FAMILY` reference rule (keyed by item ID
  / 1,000,000). These are full plate, chitin and chitin shell for all classes
  (mage crystal, crimson and complete), plus the 5xx dragon sets (Dragon Flight,
  Mythril, Ron's, Trial). Armour merchants therefore sell up to plate tier. The
  native client builds the shop list from its own item table, so the original
  client still lists them. The isolated local client
  (`scripts/local_client_tables.py`, owner-approved) clears their selling group
  in its copy of `item_org_us.tbl`, which hides them.
- **Weapon grade cap (migration 030, owner rule):** weapon merchants (item
  selling groups 201 and 101, kept as `SHOP_MAX_GRADE` reference rules) sell
  only low-class items. Middle- and high-class items, by the item table's grade
  (the in-game "Item Grade" line), are refused at purchase. The isolated local
  client hides them as well.
- **Shop group check:** the known 1453 server sells an item when the NPC group
  equals the item's selling group × 1000 plus 0, 1, 2 or 72. RE-KO also
  requires the item ID's last three digits to equal the NPC group's last three
  digits, which is stricter and matches what the native shop window lists.
- **Migration 014** (`quest_content`):
  - LICH 4501, the El Morad Symbol dropper, spawns in zone 2: three groups of
    four at the supplementary 2086 K_NPCPOS positions, with the 1453 monster
    template. Karus quest 69 and El Morad 883 use it. Karus players reach zone 2
    only while it is open to them.
  - Wild Bandicoot 851 drops Teeth of Bandicoot (slot 2, 5000). Its 1453 twin
    801, with the same name and stats, has that drop; 851 keeps the slot and
    chance with the item stripped.
  - Boss Rabuma 7003 drops Proof of Orc Bandit Boss (slot 2, 10000), extending
    the suppression loot repair.
- **MSS I (600):** Kugar in Moradon sends the player into zone 81 at its 1453
  START_POSITION on acceptance, like 603/605. Portals 811/812 return home, and
  so does cancelling inside zone 81. Unlike 82/83, Rabuma's death does not close
  the shared zone, so later players can still enter and finish 600.

## Helper rules without a supplied script

Six helper-rule file names had no Lua in any supplied package; the known 1453
rules and tables define what each NPC does.

- **`21611_delaga.lua`** (rule 4153, quest 415): a misspelling of the Karus
  Knight Clerk's file. It runs the tracked clerk script (event 240 menu).
- **`18010_cabal.lua`** (Warden Kabal, clan arena zone): the rules hold only
  the greeting, so the script is a greeting. The later package's Warden quests
  use other rules and are not applied.
- **`27011_KC.lua`** (KC Hemes): greeting only. The NPC keeps its owner-approved
  Power-Up Store service ([world services](world-services.md)).
- **`25000_Prisia.lua`** (Prasia, Valentine chocolates): the greeting is a file;
  the six exchange rows (flags 574-578, shared event 105) are generated per row
  from their exchange (`chocolate_script`), repeatable, with the two scroll rows
  of 575 restricted to their nation. The original client item table has none of
  the chocolate items, so the exchanges cannot pay until those items exist.
- **`18017_Nusram.lua` / `18018_Clasras.lua`** (spring-festival love-letter
  chain, quests 537-544): hand-written scripts; generic synthesis is disabled
  for both NPCs. Each nation's giver offers the letter quest (letter item on
  accept), the other NPC swaps it for the reply (state 3), and the giver pays
  the reply's exchange. The ring-ingredient, ring-delivery and necklace quests
  then follow, each offered only after the previous one is complete (inferred
  from the dialog order), with the ring paid at the delivery NPC. Dialog line
  assignment is inferred from speaker and wording. Neither NPC has a spawn in
  the imported world.

## Remaining quest gaps

These need evidence or an owner decision before they can be implemented:

- **NPCs absent from 1453 data:** 525 (13016), 537-545 and 555 (18017/18018;
  their scripts are absent too) and the Prisia chocolate event 574-578 (25000).
  2086 places 13016 and 25000 only at new-Moradon coordinates.
- **Heppa crafting (130-134, 141-146):** rewards of 130, 141 and 146 are absent
  from 1453 ITEM; the others need levels above 80.
- **Practice Dagger +4 (104):** no 1453 source.
- **Alternate suppression flags 602/604/606/608:** no exchange or 2086 event.
- **Sarvis (449):** the item has no source and the quest needs level 100.
- **Not quests:** Laek 445 (PvP bookkeeping), internal flag 500, Hemes name
  services (426-429, 450, 451, 556) and client-only quests 529-535/701/702.
