# Remaining feature backlog

This is a selection menu, not authorization to port every private-server feature.
Completed work belongs in [README](../../README.md) and maintained subsystem notes;
completed task IDs are retired, never reused. Remaining IDs stay stable.
“Partial” names a bounded implementation with a specific gap; “Unverified” needs
original1453 evidence before deciding whether to implement it. P1/P2/P3 indicate
suggested priority, not scope commitments.

**Size** is a rough guess at the work left, not the whole feature: **S** = a
few hours, one small commit; **M** = about one working session; **L** = several
sessions or a research pass first; **XL** = a multi-week subsystem; **Check** =
code done, only the in-game check remains; **—** = nothing left. Update a row's
status and size in the same commit that changes the feature, and add owner
requests that are not yet built as new rows.

Source abbreviations: GS = known 1453 game server, AI = known 1453 AI server,
DB = local supplied1453 exports, Rust=`crates/reko-server/src`. These references
are outside Git. The source packet dispatch is
`GS/User.cpp::HandlePacket`; source enums are not native1453 layout specifications.
Existing handlers do not establish complete retail behavior. Preserve the working
[world services](../re/world-services.md), [combat](../re/skills-combat.md),
[quests](../re/quests-progression.md), [social](../re/social.md),
[accounts](../re/accounts.md) and [skillbars](../re/skillbar.md).

## Quests and progression

| ID | Task | Status | Priority | Size | Reference / verified gap | Depends on |
| --- | --- | --- | --- | --- | --- | --- |
| QUEST-04 | Specialist and branching quest coverage audit | Partial | P1 | — | Data quests are synthesized from QUEST_HELPER/ITEM_EXCHANGE/QUEST_MONSTER. Native list entries, accept-side items, type-3 key/suffering steps, PvP objectives (direct and DoT), holy water, spies, Rothen and MSS I work, and every synthesized variant is walked by automated tests. Item sources use owner-approved shop and migration-014 rules. Moira's chests and Jewel of the Abyss trade work. Remaining gaps are listed in [quests](../re/quests-progression.md#remaining-quest-gaps): NPCs absent from 1453 data and Heppa crafting (evidence-blocked). Moira's lottery trade 448 works. | ordinary quest infrastructure |
| QUEST-05 | Normal mastery and high-level skill unlock quests | Done; in-game check pending | P1 | Check | 408 `PromoteUser` (novice to master, flags 1-4, native 0x34, party class update), repeatable ingredients and skill quests 51-54/510-523 are tested per class and nation from raw drops. Confirm the master NPC dialogs and class icon in the native client. | QUEST-04 |
| PROG-01 | Death XP loss, delevel and resurrection XP refund | Done | P1 | — | Rust `death.rs`: known 1453 shares (monster 5%, patrol guard or enemy homeland 1%, players 1% only in the enemy homeland; none below level 6, in war/event/arena zones, Forgotten Temple or Delos), delevel without removing points, native `0x1A`/`0x1B`, a persisted refundable monster loss that respawn or zone change forfeits and priest resurrection returns once. See [death experience](../re/quests-progression.md#death-experience-and-resurrection). Deaths from a player's damage over time count as player kills. Mage Armor reflection deaths count as player kills. Stone of Life has no self-resurrection (owner decision). | CLASS-05 for other resurrection items |
| PROG-02 | Normal stat and skill reset services/fees | Done; in-game check pending | P1 | Check | Kaishan quest 407 opens the native reset window (`34 01`). Fee quote, stat reset and skill reset (`34 05/03/04`) follow known 1453 fees, refusals and replies and commit atomically; base stats come from the original creation table. See [quests](../re/quests-progression.md#stat-and-skill-reset-407). Confirm the window, refusal messages and skill tree refresh in the native client. | ordinary quest infrastructure |
| PROG-03 | XP/NP/coin modifiers from premium, equipment and server events | Done; in-game check pending | P3 | Check | Monster XP/NP/Noah apply damage share, level modifier and party split, then 1453 Type 4 scroll buffs (categories 11 XP, 15 NP, 16 Noah) additive with Valkyrie costume bonuses, then the operator `op rate` server multipliers (1-10x, persisted). Premium (no grant source), king bonuses (no king system) and PvP-kill NP buffs are skipped; fixed quest rewards are not scaled, as in 1453. See [quests](../re/quests-progression.md). | ECON-02, WORLD-06 if selected |

## World, monsters and navigation

| ID | Task | Status | Priority | Size | Reference / verified gap | Depends on |
| --- | --- | --- | --- | --- | --- | --- |
| WORLD-01 | Terrain/shape collision and safe navigation | Won't do (owner decision) | P1 | — | The original game moves monsters straight toward targets, through walls; the owner keeps that so monsters cannot be lured into obscure places or clipped. Rust `npc_ai.rs::move_toward` stays straight-line. | None |
| WORLD-02 | Patrol paths/movement3 and remaining movement modes | Done; data-limited | P1 | Check | Movement type 3 walks the spawn route once in straight lines (owner rule: no pathfinding), resuming from the nearest point after combat. Most 1453 route values are corrupted; migration 021 recovers four guard routes from strictly matched 2086 rows, others stay stationary. See [world services](../re/world-services.md). | None |
| WORLD-03 | Monster skill casting, elemental/ranged special attacks and healing | Partial | P1 | Check | Monsters cast their first magic slot with known1453 selection, damage, area, DoT, debuff, stun and drain rules; see [monster spells](../re/world-services.md#monster-spells). Monster heals and second/third slots stay inactive as in1453. Remaining: projectile visuals without a flying phase need an in-game check; NPC-versus-NPC magic belongs to WORLD-04. | CLASS-06, WORLD-01 recommended |
| WORLD-04 | Family/boss assistance and NPC-versus-NPC targeting | Done | P2 | — | Town guards attack nearby monsters; guards and towers in 71/72 and war zones attack enemy-nation players; same-family act 3/4 monsters and bosses call help (owner-kept Open-KO intent). 1453 has no monster-versus-NPC targeting. See [world services](../re/world-services.md#town-guards). | WORLD-03 for healer assistance |
| WORLD-05 | Bind points, removal and saved respawn choice | Done | P1 | — | Rust `bind.rs` handles `WIZ_OBJECT_EVENT` types0/7 with the 1453 nation rule and range, persists the choice per character and `town.rs::respawn` uses a living bind in the same zone (not Delos). Zone changes clear it. Gate/Escape warp to the bind point. See [bind points](../re/world-services.md#bind-points). | WORLD-01 for safe destinations |
| WORLD-06 | World time and weather | Implemented | P3 | — | Shared local time, hourly source weather, zone-specific skies and operator overrides. The supplied damage routine discards its weather adjustment. See [world services](../re/world-services.md). | None |
| WORLD-07 | Dynamic event spawns, rooms, trap/door/lever/object controllers | Done for existing events; in-game check pending | P2 | Check | Gates (NPC 50), levers (NPC 55) and Delos safety gates from `K_OBJECTPOS` load in Delos, Bifrost and war zones 61-63; native `0x33` lever pulls flip the lever and its gate (own-nation or neutral levers, war running in 61-64, Delos only for the owner clan chief during the battle) and reset to table state between events; late joiners get the current state. War-zone warps lack destination data; barricades are not NPCs in 1453; the temple and BDW keep their own wave/room logic. See [world services](../re/world-services.md). | WORLD-01; EVENT tasks as appropriate |
| WORLD-08 | Zone access, hostility, tariff and PvP rule matrix | Done; in-game check pending | P1 | Check | One per-zone rule table (`zone_rules.rs`, 1453 > Open-KO > 2086) drives entry (level, nation, NP), PvP mode, safe areas, cross-nation trade/party, death XP, kill NP, relog-home, town scrolls and the zone ability packet; event runtime gates stay authoritative. See the zone rule table in [world services](../re/world-services.md). | LAN-01, CLASS-01 for PvP |
| WORLD-09 | Complete radius/model range and line-of-sight equivalence | Done | P2 | — | Matches 1453: ranges are 2D (no height rule) and the known 1453 server has no line-of-sight check; wall blocking of skills is done by the client itself. RE-KO keeps its skeleton-radius reach. See [range and line of sight](../re/skills-combat.md). | WORLD-01 |

## Class, combat and item mechanics

| ID | Task | Status | Priority | Size | Reference / verified gap | Depends on |
| --- | --- | --- | --- | --- | --- | --- |
| CLASS-01 | Player-versus-player damage and hostility | Partial | P2 | — | Rust `pvp.rs` applies physical/magic player damage, hostility, party/clan safety, death and kill NP (1453 CZ/Ardream values, BDW half of Ardream, 1453 party split; direct and DoT kills) in Arena48 pits, CZ/Ardream71/72 and war zones31/61..69; see [PvP combat](../re/skills-combat.md#pvp-combat-and-4-class-skill-behavior). The Judge lobby refusal follows known1453 server behavior (no attacks or player skills from the safety area); RE-KO also refuses when only the target is inside. The zone policy matrix (WORLD-08), death XP (PROG-01) and the war/siege controllers (EVENT-02/04) are in place. Remaining: retail probability audits. | LAN-01, WORLD-08 |
| CLASS-03 | Rogue player-specific effects and detection | Done; in-game check pending | P2 | Check | Stealth, Cat's/Lupine Eyes, Smoke Screen, Illusion, Concentration, Critical Point and Armor Cancellation work; detection resets on entry/zone change/respawn; basic attacks and every area curse strip enemy stealth as in 1453. Detection itself is client-side in 1453; Secrecy has no 1453 handler. See [skills](../re/skills-combat.md). | LAN-01, CLASS-01/02, WORLD-05 as relevant |
| CLASS-04 | Mage transport, shields/reflection and control effects | Done | P1/P2 | — | Transport, shields, Mage armor reflection, mana burn/drain, player damage/DoT/slow through the PvP path, the 1453 lightning success-rate gate and resistance roll work. 1453 rolls nothing for freeze; monsters have no reflect state. Blink indoor geometry stays out of scope (no terrain pathfinding). | WORLD-01/05, LAN-01, CLASS-06 |
| CLASS-05 | Priest remaining curses, sleep, resurrection and player defenses | Done; in-game check pending | P1/P2 | Check | Self heals/buffs/cures, monster HP/AC curses, monster sleep, resurrection, Slow/Massive monster modifiers, all priest curses on players in PvP zones, Elysian Web and Curse Refraction (25% of curses reflect onto the caster, the rest are blocked; never re-reflected) work. 1453 rolls no success chance for Type 4 curses. Confusion has no monster effect. See [priest findings](../re/skills-combat.md). | LAN-01, CLASS-06, PROG-01 as relevant |
| CLASS-06 | Common sleep/stun/root/slow/reflect and threat state execution | Done | P1 | — | Slow and stun use the exact 1453 resistance roll (Cold Wave cold, others lightning); monsters under stun/sleep suspend moving, swinging and casting; players under stun/slow/freeze get movement and skill refusals; zone change and death clear them. 1453 has no player sleep or root (no such type 4 rows). | WORLD-03 interaction audit |
| CLASS-07 | Warrior player-dependent secondary effects | Done; in-game check pending | P2 | Check | Physical skills, stuns, slows, Exceed Break durability destruction, Descent, Sacrifice, buffs and passives work. Binding and Provoke deal the 1453 Type 7 table damage (10 HP) to hostile players and pull monsters; 1453 has no other player effect for them. See [warrior findings](../re/skills-combat.md). | CLASS-01/02/06 |
| CLASS-08 | Exact attack hit/miss, cast/combo/launch timing audit | Done; in-game check pending | P2 | Check | Basic and Type 1/2 skill hits roll the 1453 hit rate against player and monster evasion (non-relative hit types use the skill rate; misses still pay costs and reply -104); WIZ_ATTACK drops intervals below the unbuffed right-hand delay + 10 (mages exempt). 1453 does not validate cast time; drains do not roll. | Native animation/packet capture |
| ITEM-02 | Equipment bonuses and on-hit effects | Done | P1 | — | Equipment stats, resistances, elemental bonus, HP/MP drain, MP damage and mirror (owner rule: reflects to player attackers only, not monsters) work, plus 1453 armour set bonuses (SET_ITEM, races over 100, slot-combination keys; AC/HP/MP/stats/resistances; migration 022). Costume SET_ITEM rows are covered by costumes; necklace/glove single-item rows stay unapplied (use unconfirmed). See [equipment](../re/skills-combat.md#equipment-elemental-and-mirror-bonuses). | CLASS-01/06 for player effects |
| ITEM-03 | User bag stack merge/split semantics | Done | P2 | — | Known 1453 `ItemMove` and the native client move or swap whole bag slots; same-item stacks never merge or split there (counts change only through shop, storage, trade and loot paths with their caps). RE-KO keeps that, checks the item at the source, and refuses moves while trading, running a stall or in the Chaos Dungeon. | None |
| ITEM-04 | Accessory enchanting and remaining reverse upgrades | Partial | P3 | S | Normal upgrades, +7 Reverse Scroll conversion, accessory compounding to +5 and the 1453 Accessory Enchant Scrolls (379160000-379164000, 100%, normal anvil path) work; see [upgrade rates](../re/upgrade-rates.md). Remaining: reverse-scroll rows for class-0 extensions 3/9/10/17/23 stay refused until an in-game check shows those items are upgradeable; native acceptance of accessories in the anvil window is unverified. | ITEM-02 recommended |
| ITEM-05 | Chaotic Generator and special item exchanges | Done | P2/P3 | — | Every 1453 `ITEM_EXCHANGE` path the native client reaches works (NPC/quest Lua exchanges incl. Heppa, Chaotic Generator, Moira, Hemes, Bifrost). The generic special exchange (5B/0B) has no 1453 data or client sender; pet, seal and seasonal rows have no reachable NPC. See the item exchange inventory in [world services](../re/world-services.md). | QUEST-04; EVENT-03 if access gated |
| ITEM-06 | Sealing/unsealing, binding and expiring/rental item metadata | Partial | P3 | L | Item sealing/unsealing works (flag byte 4 per item on bag, equipment and inn, 1,000,000 Noah, account seal password set by the first seal, blocked for trade/NPC sale/stall/mail/upgrade/destroy); see [services](../re/world-services.md#item-sealing-0x5b-08). Krowaz binding (type 3) answers "Seal Failed"; serials, rental/expiry metadata and character sealing are not modelled (source rental handler is TODO, character sealing empty). | Native in-game check of the seal window |
| ITEM-08 | Permanent Valkyrie costume equipment and bonuses | Bounded / owner policy | P2 | — | The eight original Peddler variants equip in the two native auxiliary slots, persist and provide selected HP/AC/monster EXP/Noah bonuses. Owner explicitly requires permanent items. Timed conversion is deferred until requested, with per-instance metadata and migration policy required; see [services](../re/world-services.md). Other later costume families/slots are not implied. | ITEM-06 only for a future timed lifecycle |
| ITEM-09 | Item-cast skills (thrown items, scrolls, resurrection) | Partial | P2 | S | Every learnable class skill reaches a handler; the audit of group-0 item skills added routes for thrown damage items (Spell of Flame/Fire Ball, Prayer of Hell Fire/Rage/Anger, Styx, Sling, Snow Ball, Explosive Arrow, Poison Arrow of Harpy, Nova shells), Acid Potion and durability shells (armor wear), enemy debuff items (Net, Reverse Life, Diffusal; Prayer of Earth and Madness Scroll (L) refused by owner decision), Call Party, Call Clan Members, Bind and Teleport Friend scrolls, self-resurrection scrolls, Laying on of Hands, Abyss Eye and fireworks. Remaining without evidence or system: Chamber transport pieces (no Type 8 rows), siege shells with unclear signs and siege-weapon scrolls (moral 31), guardian and pet summons, monster summon staffs, size curses (Maximize/basic), Continuance Item, Abyss Lullaby/Fire. See [item skills](../re/skills-combat.md#item-cast-skills-and-the-coverage-audit). | CLASS-01, LAN-02 |
| ITEM-07 | Durability threshold appearance and exact wear edge cases | Done; in-game check pending | P2 | Check | Weapon wear on basic attacks and once per offensive skill cast (owner rule; 1453 wears only on basic attacks), armour wear on monster melee and PvP basic hits, sized by calculated damage (killing hits wear in full, as in 1453). Other players see the native 70%/30% damaged look; NPC repair and Magic Hammer restore it. See [durability findings](../re/skills-combat.md#damage-equipment-and-durability). | LAN-01 for other-player appearance |

## LAN, social and player economy

| ID | Task | Status | Priority | Size | Reference / verified gap | Depends on |
| --- | --- | --- | --- | --- | --- | --- |
| LAN-01 | Shared player registry, user region entry/exit and movement/appearance | Done; in-game check pending | P1 for LAN | Check | Online snapshots, native IN/OUT, movement/appearance, rotation (`0x09`, throttled to one relay per 100 ms), skill/attack/level visuals, target HP bars and disconnect cleanup work. The native user-in record carries no heading, so a player entering view faces the default way until their next turn. See [social systems](../re/social.md). | AUTH-01 for token binding |
| LAN-02 | Parties and party finder | Done; in-game check pending | P2 | Check | Eight-member parties with invite/consent, leave/kick/disband, promotion, roster, party chat, group buffs, loot cursor, member poison/curse status, and the native party board (`0x4F` seeking-party register, list filters, board invites, head text) work. See [social systems](../re/social.md). Block/Allow party requests are client-side only: the blocked client answers invites with the ordinary refusal, which the server already handles (see social). | LAN-01, friendly skills |
| LAN-04 | Clans, grade/NP, symbols/capes and alliances | Done | P2/P3 | — | Clans, roles, chat, grades, capes, alliances, per-nation ranking symbols and clan battles (`/Clan_War`, `/Surrender`; native 3C 13..17, records in `clan_war_records`) work; see [social systems](../re/social.md). The clan list page (`3C 0C` request has no reply parser in the native client) and a clan bank (no client UI) are unreachable; NP donation has no client UI. | LAN-01, AUTH-01 |
| LAN-05 | Private messaging, friends and social chat routing | Done | P2 | Check | Normal/shout, membership-restricted party/clan chat, native private target selection and message blocking work. The native friends list (`0x49`, 24 entries, client-polled online/party status) persists per character; see [social systems](../re/social.md). Alliance chat (type 15) works with LAN-04 alliances. | LAN-01/02/04 as appropriate |
| ECON-01 | Player-to-player trade | Implemented; native UI acceptance pending | P2 | Check | Native0x30 consent/offers/both-confirm/cancel, post-exchange slot/stack/weight/coin simulation and one two-sided SQLite commit. Disconnect/teleport and external inventory changes cancel safely. Remote trade-board and pet/user-data payloads remain outside scope. See [social systems](../re/social.md). | LAN-01, AUTH-01 |
| ECON-02 | Player selling/buying merchants | Partial | P2/P3 | — | Native selling stalls support listings, nearby purchases, atomic item and Noah transfers, and disconnect cleanup. The supplied server's separate buying-stall opcodes are outside the original client's selling dispatcher. | LAN-01, ITEM-03, AUTH-01 |
| ECON-03 | Letters, attachments and mailbox | Done | P3 | — | Letters via native `0x6A` category 6: unread count, lists, read, send with item/Noah attachment (5000/10000 Noah postage), claim-once take, delete, 7-day return and expiry (migration 023). See [letters](../re/letters.md). In-game check pending. | AUTH-01; LAN-01 for live notifications |
| AUTH-01 | Password validation, login token binding and duplicate-session handling | Done; in-game check pending | P1 before LAN exposure | Check | Salted Argon2id passwords, locked faction choice and persistent bans; the game login binds by the account and password the native client re-sends, so several clients on one IP log in together (password checks queue for a slot). A password-verified login for an account already in game takes it over: the old session is saved and closed first, then the new login succeeds (the native client clears its stored password on `F3 05`, so its kick and automatic re-login cannot work). See [accounts](../re/accounts.md). | Native login-token evidence |
| CHAR-01 | Normal character deletion and appearance change | Done (deletion); appearance change not reachable | P2 | — | `WIZ_DEL_CHAR` 0x03 deletes after account-password confirmation, refuses clan chiefs, online or selected characters, and removes every per-character row in one transaction; see [accounts](../re/accounts.md#character-deletion). The native 1453 client never sends or handles `WIZ_CHANGE_HAIR`, so appearance change would need an owner-approved client change; see [accounts](../re/accounts.md#appearance-change-not-reachable). | AUTH-01 recommended |
| CHAR-02 | Name, nation, gender and job-change consumables | Done (name); others not reachable | P3 | Check | The Name Change Scroll opens the native `0x6E` dialog through `/rename` (the scroll has no effect skill); the rename is atomic, ends the session, and is limited to towns outside events. Nation, gender and job change have no native 1453 client path. See [accounts](../re/accounts.md). | AUTH-01, ITEM-06 for metadata if needed |

## Events, PvP services and optional private features

| ID | Task | Status | Priority | Size | Reference / verified gap | Depends on |
| --- | --- | --- | --- | --- | --- | --- |
| EVENT-01 | Arena challenges, duels and clan challenges | Done; in-game check pending | P3 | Check | Rust `challenge.rs` handles native0x75 1v1 and clan challenges: consent, eligibility, timeout and atomic Arena48 transfer; see [social](../re/social.md#pvp-and-clan-vs-clan-arena-challenges). Known 1453 server behavior has no result packet, win/loss record or leave penalty; arena kills move no NP, experience or quest credit. | CLASS-01, LAN-01; LAN-04 for clan duel |
| EVENT-02 | Nation wars, invasion, monuments and rankings | Partial | P3 | M | Lunar War (61/62/64) and Dark Lunar War (63) run with gates, keepers that fight the enemy nation, monument scoring, NP, victory bonus, kick-out, homeland invasion, captains (fame 100, commander chat type 13) and the last-winner byte in select/zone-change replies; see [events](../re/events.md). 1453 keeps no per-war ranking and the client ignores `WIZ_BATTLE_EVENT`. Remaining: Snow War (zone 69 objects not loaded). War levers stay open to any player of the nation (owner decision 2026-12-04; 1453 limits them to captains/king). | CLASS-01, LAN-04, WORLD-07/08 |
| EVENT-03 | Forgotten Temple/Bifrost and timed dungeon waves | Partial | P3 | — | Forgotten Temple is implemented with Iris entry, 1453 waves, chests and queued full-bag delivery; see [events](../re/events.md). Border Defence War runs under owner rules: bracket queues, isolated 8v8 rooms in zone 84, monuments, kill score and a local NP reward proposal; see [events](../re/events.md#border-defence-war-zone-84). Monster Stone/Chaos/Juraid-style additions are not 1453 requirements. | WORLD-03/07, LAN-02 for party events |
| EVENT-04 | Castle siege, ownership and tariffs | Done | P3 | — | Sunday Castle Siege with countdown, clan hostility (allies exempt), persistent ownership, per-viewer artifact nation, Arendil registration (1,000,000 Coins), recapture (artifact respawns 10 s after each capture for the other registered clans; owner rule 2026-12-04) and the Moradon/Delos tariff work; see [events](../re/events.md). Unconfirmed: schedule war-type byte. | EVENT-02, LAN-04, WORLD-07 |
| EVENT-05 | King election, treasury/tax and king events | Done; in-game check pending | P3 | Check | King system on native `0x78`: monthly per-nation election (nomination by top-10 clan chiefs, one vote per account at level 20), persistent king flag in user-in, homeland tax/treasury (spent tax cannot be withdrawn twice), Noah/XP events, prize, weather, royal order and `op king` commands. Impeachment is empty in 1453; scepter given from the Grand Chamberlain; The own-character king mark is set in MYINFO (rank byte after the hair, confirmed in the native parser). See [king](../re/king.md). | LAN-04, EVENT-02/04; AUTH-01 |
| OPTIONAL-01 | Cash shop/web mall, premiums and external delivery | Missing / Unverified | P3 | XL | GS `ShoppingMallHandler.cpp` and database/web paths; Rust only has ordinary game items and currencies. User can choose to omit monetization entirely. Do not introduce external-account or SQL-server dependencies for the LAN project. | Explicit product decision |
| OPTIONAL-02 | GM operator tools, bans/mutes/teleports and announcements | Partial | P3 | — | Existing admin tools include training commands, GM movement, teleports, monster summoning, server-wide announcements, temporary account chat mutes, a private online roster and named session disconnect. Persistent account bans (`op ban/unban/bans`) refuse login with native result 4, which the client shows as maintenance. Further operator workflows only on request. See [admin testing](../re/admin-testing.md). | AUTH-01, LAN-01 |
| OPTIONAL-03 | Helmet visibility, custom cape, Logos Shout and cosmetic services | Done (Logos Shout); helmet not reachable | P3 | Check | Native cape purchases and Logos's Shout (`0x7D`, one charge per server-wide banner, mute checks) work. The 1453 client neither sends nor handles the helmet toggle (`0x87`). See [social systems](../re/social.md). | LAN-01, ITEM-06 if consumable state |
| OPTIONAL-04 | Mining, soccer and other source-private systems | Won't do (owner decision) | P3 | — | Owner (2026-12-04): mining and soccer are not 1453 gameplay and not wanted. Known 1453 server code calls its mining start a mock-up without area checks. | Explicit feature selection |

## Open differences from known 1453 server behavior

Found in a 2026-12-06 source audit. Each needs an owner decision or a native
client check before RE-KO changes:

- **NPC sell-back price:** 1453 pays buy price / 6 per unit (full price for
  full-price items); RE-KO pays a quarter (`shops.rs`). Check the sell price the
  native shop window shows.
- **Manual loot range:** 1453 allows pickup within 11 m; RE-KO allows about
  15.6 m (`loot.rs`).
- **Letter postage:** 1453 charges 1000 Noah for a plain letter, 5000 for a
  letter of the second type without an item, 10000 with an item, and refuses
  senders who are trading or running a stall. RE-KO charges 5000/10000 (see
  [letters](../re/letters.md)). Check the client's postage text.
- **Inn fee in PK zones:** opening the inn in zones 71-73 costs 10,000 Noah in
  1453 (the open fails without it); RE-KO charges nothing. Only matters if
  those zones have innkeepers.
- **Clan NP contribution:** in 1453, every NP gain of a member of an accredited
  clan (flag 3 or higher) moves 1-7 NP (by member count) to the clan; RE-KO has
  no such deduction.
- **Karus war-zone trigger area:** zone 1 event 1011 tiles come from the older
  map layout (552 tiles); the 1453-named map has the same terrain with 80
  tiles. Rebuild them from the 1453 layout if the trigger area feels too large.

## Source limitations

Do not create a “port everything” ticket from a method name alone:

- GS `RentalHandler.cpp::RentalSystem` reads an opcode and leaves both rental
  branches commented with `TODO`. Rental cannot be faithfully completed from it.
  Item rental: won't do (owner decision 2026-12-06); 1453 rental tables are empty
  and its rental NPCs (type 78) are never placed.
- GS `SealHandler.cpp::CharacterSealProcess` is empty. Character sealing needs
  a separate original-client/source investigation if selected.
- GS `ItemHandler.cpp::RunSelectExchange` is a placeholder sending an exchange
  request; blindly copying it is not a selected quest-reward implementation.
  Rust's ordinary selected reward path uses independently recovered native menu
  packing. Audit specialized exchanges separately.
- GS `KingSystem.cpp::ImpeachmentRequest/RequestElect/List/Elect` are empty even
  though other king functions are substantive.
- `WIZ_MAP_EVENT` is a no-op in the reference incoming switch. Real server tile
  events run from validated movement/`Map.cpp::CheckEvent`; a missing packet
  response is not by itself a missing gameplay feature.
- Source mining is explicitly a mock-up. Absent runtime1453 quest Lua and maps
  cannot be reconstructed by assuming every2086 script or map is interchangeable.
  The supplied package's map and EVT quest files are the older Open-KO-era set
  (identical content), not the 1453 runtime maps or the 1453 AI room events.
- Private extra inventory/cosmetic slots, newer classes, an83-level cap and
  multi-server ODBC/AI-server processes are not automatic requirements. RE-KO
  deliberately targets the original1453 client, four classes, cap80 and SQLite.
