# Skills, combat and recovery

Original1453 main/effect tables determine skill IDs, costs, damage percentages,
range, requirements and timing. Supplementary2086 formulas are used where
documented; older1298 values are not automatically equivalent. Core handlers
are `magic.rs`, `archery.rs`, `mage.rs`, `priest.rs`, `utility.rs` and `skills.rs`.

## Supported subsets

| Class | Working paths | Important remaining gaps |
| --- | --- | --- |
| Rogue | Melee damage, percentage drains, Sprint/Swift/Light Feet, party Wolf, friendly buffs, stealth, multi-arrow volleys, poison/elemental arrows, healing/armor/AP/resistance/cures | Full detection/PvP effects, Illusion/Concentration and displacement effects |
| Warrior | Physical skills, Blooding/periodic recovery, HP Booster, stat/AC/speed buffs, MP absorption, supported defense/master passives | Retail-only taunt/AI details beyond the known 1453 table damage |
| Mage | Elemental/AoE/staff damage, NPC lightning stun, self/friendly buffs, transport, bounded player drains/control and NPC reactive armor | Full player damage, exact retail freeze/slow chances, bind points and terrain collision |
| Priest | Instant/periodic self, friendly and party healing, moral-scoped HP/AC/stat/resistance buffs, cures, Counter Curse protection, physical/offensive skills, NPC AC/max-HP/attack-power/attack-speed curses, player curses in PvP zones, Elysian Web, monster sleep, priest-paid resurrection | Monster-cast curse reflection (still blocked), curse success rolls (1453 rolls none) |

Mage cast state and paid projectile tickets have separate lifetimes. After
launch, another skill may cast and resolve while the older projectile travels.
A ticketed impact does not clear the current pending cast; a direct effect or
launch consumes only its matching skill/target cast. Late cleanup for a different
skill cannot cancel the newer cast. Fire Spear followed by Ignition is covered
in both impact orders, including duplicate-impact refusal and one mana payment
per spell. The same holds for one skill cast again before its
projectile lands (Fire/Ice/Thunder Burst, x533/x633/x733: 1.5 s cast, no
recast time): up to `mage::MAX_FLIGHTS` (4) paid flights per skill fly at
once, each impact consumes the oldest at its target, and an end stage
(`0x31 04`) with code -101 (projectile removed after impact) never cancels a
pending cast; any other code (such as -100, cast cancelled) does. A dead
caster's impacts are refused, and death and respawn clear the flights.
Captured native 1453 packets show castB starting between flyA and hitA;
known 1453 server behavior and Open-KO MagicProcess distinguish cast/fly/effect
phases. The original per-skill recast/resource checks remain; no shared250ms
impact delay or fixed animation-duration floor is introduced. Faster client
animations/transformation timing do not need a server-side wait for older hits.

Ordinary friendly effects use original target morals through `friendly.rs`.
Mage Escape also transfers eligible party members. Unsupported effects
fail without charging resources. See the
[backlog](../design/1453-feature-backlog.md) for individual dependencies.

### Friendly and party skill targets

Original `Skill_Magic_Main_us.tbl` moral2 permits a friendly selected player,
moral3 excludes self, moral4 requires a selected party member (self works solo),
and moral6 applies to eligible party members including the caster. This follows
primary1453 `MagicInstance::CheckSkillPrerequisites`, not a class-name whitelist.
Swift, Priest armor/healing/cures and Mage resistances can reach friendly players
outside the party; moral4 HP buffs remain party-restricted. Bots are reached only by
the players of their own bot party (see [social](social.md)). Arena48 and cross-nation
combat zones71/72 retain the existing hostile-player restrictions. Direct targets
also respect viewer-specific GM visibility; party membership authorizes group effects.

Living, loaded recipients must share the caster's zone. Selected spells use the
main-table range; party Type3 uses effect column1 radius and Type4 column2 radius.
Wolf108030 therefore reaches35m; group healing112557 reaches30m and Critical
Restore112570 reaches20m. Original costs, durations, percentages and periodic totals
remain table-derived. Caster resources and all recipient saves commit in one SQLite
transaction before notifications. Group recasts skip already active effects; if no
recipient can benefit, payment rolls back. Recipient HP/MP, attributes, buff/speed
effects, party vitals and cached skill state refresh without relogging.

Received beneficial buffs can be cancelled by their recipient without requiring
that recipient to learn the caster's class skill. Hostile buffs remain protected
from this cancellation. Counter Curse category29 blocks the existing hostile
player-target Type4 control path, following primary `GrantType4Buff` and curse
checks; it does not invent reflection or block Type3 drains. Resurrection Type5
kind3 and general player combat remain gaps. Accepted skill visuals replicate to
eligible nearby viewers; see [social](social.md).
Group0 item/PUS skills keep their owned self-consumable route below.

### Transformation Scroll

Original item381001000 invokes list skill472001 (main types0/1). It is not a
recovery spell and now takes a scoped path before the generic item-skill check.
An owned scroll opens native `31 09 <472001:u32>` without consuming an item.
The server remembers a self-bound list request for60seconds. A selected original
472xxx/type6 form must satisfy level, primary class mask, nation, living/self
target and zone/buff restrictions. A selection without that menu, a stale menu,
forged target, duplicate transformation or unavailable scroll cannot charge.

The world template carries only the46 supplied1453 MAGIC_TYPE6 rows
for the original scroll family, verifying model, one-hour duration and class mask
against original Skill_Magic_6.tbl. Primary Nation0 allows both nations; the
original client column25 is1 for all these rows and must not be misread as a
Karus-only server restriction. Sheriff472160 uses primary mask0010 (Mage only).
The primary fallback in MagicInstance::CheckType6Prerequisites/CheckSkillPrerequisites
allows a single Transformation Scroll instead of requiring a Transformation Gem;
selection atomically consumes one scroll and persists the timed disguise. Failed
payment/state saves roll back inventory. Original combat/stat modifiers are all
zero; no new combat bonuses are introduced. Totems and siege transformations
remain separate, unsupported paths.

Local persisted category96 stores the selected skill and expiry, not a type4 buff.
The actor and nearby players receive state29/type3 with the skill ID, followed
by type6 success with the remaining duration. GM actors first receive the source
visibility reset (state29/type5/normal). Other-player entry packets include the
same abnormal appearance. Manual cancellation sends `31 07` then normal appearance;
expiry, death and entry into restricted zones clear the visual state. Relog and
allowed cross-zone travel replay the remaining duration without another charge.
The current restricted-zone set is31/48/51..69/71..75 (Bifrost, arena, war and
combat zones); home/Eslant remain usable as the primary source permits. Full
war-time map flag changes remain outside this bounded implementation.

For monster forms, active positive type4 buffs and stealth must be removed before transforming.
The original MonsterFriendly1 behavior suppresses automatic proximity aggression
while retaining retaliation against a transformed attacker; disguise never grants
damage immunity. Basic R now uses the selected type6 model's skeleton radius
scaled by its original size, replacing the human race radius while transformed.
Target scaling, weapon reach, the owner multiplier/minimum and ordinary skill
range rules remain intact. Expired/cancelled/PvP-refused forms use the human
radius again. Form-dependent weapon/animation timing remains a separate limit.

Sources: original item/skill/type6 tables; supplied1453 MagicInstance::SendTransformationList,
CheckType6Prerequisites, ExecuteType6, Type6Cancel and User::StateChangeServerDirect.
Open-KO GameDef::__TABLE_UPC_SKILL_TYPE_6 corroborates client fields with an explicit
warning about later column naming. Socket/SQLite tests exercise all46 forms in both
nations, single scroll payment, GM visibility, class/buff/zone guards, rollback,
replay, cancellation, relog and expiry. AI regression checks disguise versus retaliation.

Direct NPC scrolls500505..500512 now use the same paid/persisted category96
lifecycle without requiring a monster selection list or substituting381001000.
Patrick, Menicia, Cougar and Hera each have separate El Morad/Karus items; exactly
one use of the matching item is consumed. Original ItemOrg24 must bind that item to the
requested skill, with a supported extension and item level bounds. The original
type6 model/duration/class/UserSkillUse/Nation fields (columns4/5/21/22/28) match
the eight primary MAGIC_TYPE6 rows: one hour, class1111, use mode3, nation2 or1,
MonsterFriendly1 and zero combat modifiers. No new runtime import is required.
The optional primary-data audit uses the local MAGIC_TYPE6_NPC.json export.

Primary ExecuteType6 exempts NPC disguises from monster-form PvP-zone and active
buff restrictions. NPC forms therefore retain allowed existing HP/AC/speed buffs,
can receive new buff scrolls and survive travel into combat zones. They still
require a living, available self caster, the correct nation and no active second
transformation. Monster forms retain their existing zone/buff restrictions;
cash-shop type4 buffs are refused while in a monster form. Disguises do not add
combat stats or damage immunity. NPC model radii use the same original skeleton/
scale lookup as monster forms. Wrong item/nation/target, replay and failed SQLite
commits leave inventory and transformation state unchanged.

### Power-Up Store self-buff consumables

The generic group0 item path previously accepted only moral1/type3 recovery and
kind97 items, rejecting original PUS kind255/type4 scrolls. Supported self-buff
effects now use the existing utility transaction: HP (flat/percentage), AC,
attack, stats and supported resistance/utility categories, plus item speed
category6. Ordinary Rogue speed skills keep their existing route. ItemOrg24 must
equal the requested skill, extension data must exist and the exact item is paid
through the same SQLite transaction as its buff/vitals/cooldown. Item level bounds
use imported ITEM_LEVEL where available, otherwise native ItemOrg26/27 for PUS
consumables; ordinary equipment level rules are unchanged.

HP500/1000/1500/2000, AC150/300/350/400 and speed150percent use their original
Skill_Magic_4 values and duration. Most are1800seconds; original long-duration
variants such as910140000/910142000 are10800seconds. Do not infer duration from
item stack count, the L/S label or later server customizations. HP60percent500054
has party moral4 in the original table; the supported path affects the caster
(including its native untargeted request), not every party member. Other-player
PUS targets are refused. Unimplemented categories/services still fail without
charging; this is not blanket support for every Power-Up Store product.

Weapon Enchant Scroll skills 500049/500051 and Armor Enchant Scroll skills
500050/500052 use native Type4 categories 13 and 14. Both last 1800 seconds.
The client tables add 5 damage to equipped weapons and 30 armor before the
normal attack and defence formulas. The two enchantments have separate
categories and can coexist with attack and defence buffs. Ordinary stacks
consume one item, and charged packs consume one use.

Cross-zone travel clears ordinary skill buffs, curses and periodic effects in
the same transaction as the new position. Item-backed Type4 buffs and supported
scroll transformations retain their original deadlines. Same-zone teleports
leave effects alone. Supplied1453 `CharacterMovementHandler.cpp::ZoneChange`
clears Type3/Type4, and `RecvZoneChange` recasts saved magic after loading.
At native zone-load completion27/2, the client receives its current
attributes/vitals and the remaining seconds of eligible effects. This does not consume
another scroll, restart its duration/cooldown, heal/refill resources or change
ordinary recast exclusion. The transformation/visibility refresh retains existing
zone restrictions. Restore occurs after loading, not at the earlier27/1 stage
where the client can still clear its buff UI.

Kind255 scroll packs store remaining uses in durability, independently of the
inventory stack count. A purchased30-use item has count1/durability30; skill use
keeps count1 and changes durability to29, then28, deleting the item only at zero.
The same applies to20-use NPC transformations and other original pack sizes.
Payment selects this rule from the consumed item's original kind, inside the
existing resource transaction. Kind97 potions, ordinary Transformation Scrolls,
arrows and other stack-based consumables retain count-based payment. Invalid
multi-item stacks of kind255 are refused rather than silently destroying packs.
The native3D update carries both actual stack count and remaining-use durability;
no client change is needed. Repairs cannot replenish consumable charges.

Evidence: primary ItemHandler::RobItem explicitly decrements sDuration for
kind255, and Open-KO UIInventory::Render displays iDurability for consumable-class
items. The previous skill tests used synthetic stacks instead of native packs;
fixtures now distinguish the two. A socket/SQLite regression purchases a real
30-use pack from Sundries, verifies every charge through exhaustion, packet
counters, duplicate/save-failure rollback and repair refusal; swift30 and NPC20
packs are also checked. Existing storage/move paths preserve durability.

Different categories coexist; an active category rejects a second scroll without
consumption. Native cancel and expiry remove bonuses, clamp HP and persist the
new limits. Socket/SQLite tests cover both nations/all four classes, exact item
payment, wrong targets/items, level/death guards, duplicate requests, rollback,
combined buffs, NPC coexistence, reload, cancellation and normal expiry.
Source evidence: original1453 tables, primary User::CanUseItem and
MagicInstance::CheckType4Prerequisites/CheckType6Prerequisites/ExecuteType6.
Open-KO1298 ExecuteType6 is empty and is not used to invent NPC behavior.

### Item-cast skills and the coverage audit

Audit of the original main table (568 class skill rows per nation): 540 reach a
working handler, and the 28 `[0,0]` rows are passives (Hinder, resist, Arrest,
endure, Bulwark, immunity, evading, Iron Skin, iron linker, boldness, valor,
Daring, Absoluteness, Matchless, Bright Dew) that the client never casts; they
apply through `utility::effective`/damage reduction. No class skill ends in the
"not implemented" fallbacks; those messages now only remain for items. The
group-0 item skills (466 rows with an item, including monster/siege/transformation
rows) split into 192 earlier potion/buff-scroll routes, 40 new routes and the rest
below.

Known 1453 `ExecuteType3` skips the class damage formula for ids above 400000, so
item skills subtract the table's first damage as is; `item_skills.rs` mirrors that
with raw first/over-time damage (element from the attribute column) against
monsters and hostile players, with a ground area for moral 10 and a caster-centered
area for moral 13. Direct type 2 (Styx) drains player MP and hurts monsters; type 4
(Acid Potion, durability shells) wears every worn armor piece of an enemy player by
the table amount and does nothing to monsters. Arrow items (item group 7) still need
a bow. Enemy debuff items reuse the priest curse path for any class; the speed curse
(category 6, Net/Diffusal; Prayer of Earth and Madness Scroll (L) stay refused by owner decision) sets the monster slow state or the
player category-6 buff.

Type 8 scrolls use `mage_special::transport` with the known MAGIC_TYPE8 rows (Call
Party/Call Clan Members summon every living member in the caster's zone, one scroll
per use; Bind returns to the resurrection spot; Teleport Friend moves to any friendly
player in the same Moradon-or-lower zone). Call scrolls refuse above zone 31 and in
the Forgotten Temple, as in the known source. Self-resurrection scrolls (480002-
480009) work only on a dead caster with a kept experience loss: revive in place with
zero MP and the table share of the loss, one scroll per use, all in one transaction. The known source also lets the scroll revive after a PvP death without returning experience; RE-KO keeps a refundable loss only for monster deaths, so it refuses then.
Laying on of Hands heals a friendly player through the friendly route, Abyss Eye grants
the Cat's Eye detection state (category 92) for its table duration, and the Lunar New
Year fireworks are an effect-only ground item.

The seven Bifrost Chamber transport scrolls (skills 490301-490307, items
389175000-389181000) have no MAGIC_TYPE8 row or handling in any reference, so
their destinations are an **owner decision**: usable only inside Bifrost (zone 31),
one scroll per use, same-zone warp to the matching boss's chamber (Arrogance/Ego,
Gluttony/Glutton, Rage/Wratch, Sloth, Lechery/Lust, Jealousy/Envy, Avarice/Greed),
a spawn-rectangle center of that boss. The table is `BIFROST_CHAMBERS` in
`mage_special.rs`; elsewhere the scroll is refused unpaid. Recast 30 s as in the table.

Still unsupported (refused before payment): siege weapon scrolls (moral 31, needs a siege
transformation), MP/HP shells (direct types 3/5 with ambiguous signs), Chief/Vice Chief
Guardian and pet summons (Type 9 event NPC spawns), Monster Summons Staff (summon list
data absent), Maximize/basic scrolls (size curse), Continuance Item (Type 4 duration
extension), Abyss Lullaby and Abyss Fire (no usable effect data), Stat Scroll, Suicide
Bomber (monster only), Cancel Life, Destination Scroll and Corps healing rows.

### Mage integration and original1453 constraints

The original1453 main table has332 Mage records across classes103/109/110 and
203/209/210:6 base,68 advanced and92 master records per nation. Costs,
requirements, timing, types, range and available type1/3/4 effect parameters match
between nation counterparts. Owner reports concern execution, not visibility.
Existing direct/periodic elemental, ground AoE and staff paths remain intact.
The socket regression now verifies level80 Igzination110575/210575, including
single payment and rejection of repeated projectile completion.

| Skills | Current execution and limits |
| --- | --- |
| Summon Friend, Gate, Escape, Blink | `mage_special.rs` reads imported supplied1453 MAGIC_TYPE8 rules. Same-zone living party summon, self town return, eligible same-zone party town return and20m forward Blink save resources/positions in one transaction. |
| Fire/Ice/Lightning Armor75 | Category25 self buffs consume the original stone and last the original duration. The first damaging incoming NPC physical hit consumes the armor and reflects elemental damage through ordinary NPC health/death/loot credit. |
| Vampiric Fire80 | Original type3/direct16 drains enemy player MP and restores half the configured drain to caster HP, capped by maximum HP. Supplied1453 computes the HP return from configured damage even if the target has less MP. NPC targets are refused before payment. |
| Freezing Distance80 | Category22 player freeze uses the original duration, rejects movement and teleports, and expires normally. The original row has speed1. The supplied implementation has no recovered HP-dependent success roll despite the original description; that exact retail probability remains unresolved. |
| Light Shock62 | Category20 ground-area targeting disruption reaches eligible enemy players, blocks R/selected-target attacks and expires normally; self/ground casts and cancellation remain available. |
| Minor Resist Master20 | Category24 ground-area enemy-player debuff applies the original six20percent resistance reductions after flat bonuses, independent of buff iteration order. |
| Lightning damage | Successful direct lightning NPC hits can stun for two seconds. Chance is truncate(50 - lightningResistance/2), bounded0..100percent. Active stun is not extended by another hit; AI stops its visible destination and pauses movement/attacks until expiry. |
| Mana Shield | Existing incoming-NPC absorption now caps absorbed HP by available MP divided by MP cost;15percent absorption costs4MP per absorbed HP. Zero MP cannot provide free absorption. |
| Friendly buffs | Original Mage resistance and Frozen Armor/Shell/Barrier categories8/2 use shared moral/range validation and atomic recipient delivery; see friendly and party targets above. |

Player resource/control effects operate only on eligible living enemy players
in Colony Zone71, Ardream72 or arena48. Party members and protected admin targets
are excluded. Freezing Distance, Light Shock and Minor Resist retain their
original descriptions' explicit exclusion of monsters. These bounded effects do
not enable ordinary player weapon/spell damage, full PvP or war controllers.
Other sessions reload committed state before handling subsequent requests;
resource/attribute notifications use the current session rather than queued
older HP/MP snapshots. Invalid targets, duplicate categories, cooldowns, missing
reagents and persistence failures roll back payment and all target changes.

Transport uses supplied1453 WarpType1/12/20 and original range fields rather
than later hardcoded replacements. Blink derives heading from accepted movement,
never client destination coordinates, and starts at the forecast's elapsed
current position. Missing heading fails before payment, matching the supplied
source's old-position orientation limitation. Imported original GTD extents
reject out-of-map endpoints; unsupported/missing terrain headers fail closed.
World collision/pathfinding and indoor Blink bounds remain incomplete. Gate and
Escape use the zone's configured start fallback: persistent selected bind points
are not implemented. Escape above zone31 and transport in Forgotten Temple55
are refused following the supplied source; frozen members are excluded.

Primary evidence: original `Skill_Magic_Main_us.tbl`, type1/3/4 tables, Zones.tbl
and GTD headers; supplied1453 `GameServer/MagicInstance.cpp` type3/direct16,
type8 and ReflectDamage, `GameServer/MagicProcess.cpp` categories20/22/24/25,
and `AIServer/Npc.cpp::RecvAttackReq`/FAINTING_TIME. Open-KO1298/9
`src/Server/AIServer/Npc.cpp` corroborates the same two-second resistance formula
specifically for lightning; the primary customization applies it more broadly.
Only lightning is added here; Fire damage is not turned into a stun.

Reflection intentionally uses the computed expression
`((230 * damage / (resistance + 250)) / 100) * 25`, retaining integer rounding.
The supplied source computes that value but erroneously applies full `damage`;
it also derives the element from a group modulo inconsistent with original
Mage groups. The local implementation uses branches5/6/7 for fire/ice/lightning
and the computed reflection value. This is a documented source correction,
not proof of untouched retail reflection balance. Reflection currently uses
actual incoming HP damage; player and monster-spell reflection remain separate.

A player's lightning stun is decided by the native 1453 client: each `0x31/3`
effect with data[1]=1 of a lightning Type 3 skill rolls its own stun (Shock
Stun about 50%), then blocks movement, attacks and skills for 3 seconds. No
packet forces or ends that freeze. So a landed server stun sends the victim
`STUN_ROLLS` (5) copies of the effect (about 97% for Shock Stun; mage
lightning stuns roll lower on the client). If the client
still sends a moving packet (speed above 0) during the stun, it did not freeze;
the server ends its stun and accepts the move. Earlier versions warped the
player back instead, which looked like teleporting.

Control success against players follows the known 1453 roll for enemy-cast
slow and stun (Cold Wave uses cold resistance, other speed curses and stun use
lightning): resistance under 125 counts as 110, the roll is 0..=(250 or
resistance) minus resistance, and the effect is resisted when resistance is at
least the roll. That is about 21% at low resistance and nothing from 125
upward; it replaces the earlier approximated percentages. Freeze (category 22)
has no roll in the known source, Shock Stun keeps its fixed owner-approved
stun, and monster targets keep the lightning formula above. Lightning stun on a player first passes the spell's table SuccessRate, as the
known source does only for direct lightning damage: a rate under 100 passes when
it exceeds a roll of 0..=(100-rate)*10 (rate 30 passes about 4% of the time),
then the resistance roll applies. Slow and other control curses have no such
gate. Reflection: known 1453 reflects through the armor type on any damaging
player hit (basic and skill, arrow, direct magic) and on monster-cast instant
damage; both already work here (armor consumed, mirror items unchanged).
Curse Refraction blocks or reflects only player-cast curses; monster curses are
blocked, with no known reflection path. Monsters carry no reflect state, so
player spells are not reflected by monsters. The known type 7 handler only
subtracts HP, and the original type 4 table has no sleep, root or zero-speed
rows (no buff type above 32), so monster sleep (priest Type 7 skills) and stun
remain a local owner-approved suspension of movement, swings and casts without a
wake-on-damage rule, and there is no player sleep or root.

Absolute Power, Instantly Magic, Bright Dew regeneration and
Absoluteness/Matchless damage reduction already work and are retained. Ice
category6 NPC slow continues to use original duration/speed; full retail slow
success/resistance fidelity is unresolved. Internal branch9 `whipping` remains
unsupported and is not treated as a missing visible skill-tree button.

The extended socket/SQLite regressions cover both nations' level80 fire,
three armor casts/stone use, Blink direction/boundary validation, player-only
resource/control targets and expiry. Other behavioral regressions cover party
transport persistence/refusal, NPC stun/expiry, one-shot reflection and Mana
Shield resource bounds. These do not establish complete live QA of all332
records. Generated per-record reports/raw inputs remain local under ignored
`logs/`, outside Git.

Costs, cooldowns, reagents and persistent effects commit atomically. Cast and
projectile stages cannot charge twice; bounded paid tickets limit impacts and
reject unbound/exhausted completions. Multiple Shot/Arrow Shower use original
three/five-arrow counts. Post-launch movement/animation cancellation does not
discard a paid projectile. Movement forecasts alone must not clear a mage cast;
explicit phase4 cancels it. Five-second projectile expiry is an inferred local
policy, not a recovered1453 flight-time constant. Animation minimums need work.

### Multiple Shot and Arrow Shower flight indices

Original108515/208515 require15Archery points,40MP and3arrows;
108555/208555 require55points,150MP and5arrows. Both original recast fields are0;
cast animations are1300/1500ms. Do not add a shared basic-attack recovery lock
to these skills or require an earlier animation to finish after its arrows launch.
Learning and bow requirements remain enforced; no extra skill points are granted.

Original1453 captures show a volley index pattern of `base,base,base+1` or
`base,base,base+1,base+2,base+3`. Open-KO `MagicSkillMng::FlyingType2` corroborates
the duplicated base: it emits the central projectile then increments side indices
starting from the same value. Side directions spread15degrees per pair. Its
`N3FXMgr` evaluates character boxes/target arrival and world/terrain collisions;
each projectile reports its actual hit target or ground miss independently.
Supplied1453 `MagicInstance::ExecuteType2` explicitly leaves impact selection to
the client and pays all arrows in MAGIC_FLYING, not once per impact.

Server tickets now preserve separate volleys, including overlapping recasts of
the same skill. Each index has a bounded impact quota (two for the base, one per
remaining used index). A first base collision's phase4/-101 cleanup must not erase
the client's skill mapping while the other base arrow is still in flight. Cleanup
is acknowledged after that index's quota is exhausted. A stale-map skillID0 impact
or cleanup is resolved only to an unambiguous, same-zone, unexpired paid index;
unbound ID0 completions are ignored without a false learning-error notice. They
cannot launch or purchase a new volley. Zero-ID collisions and cleanup reported
by nearby clients for another player's volley are ignored before skill validation.
A later impact cannot reuse an exhausted side index to consume a different
arrow. Unmatched/exhausted/expired impact
reports are logged and ignored without a chat failure or damage. Captured side
arrows can travel onward to terrain beyond the five-second paid hit window;
that harmless late collision must not become a player-facing resource error.
Late cleanup still acknowledges release of a no-longer-live index; it cannot
erase a currently active shared index or create a new damage entitlement.
Native result data3 is0 on success or
-104 on a miss, rather than echoing a projectile index as a result code.

The flight stage is not refused for its target: an arrow drawn at a monster that died
meanwhile is paid and flies on, as in 1453 (a refusal cost the whole draw and wrote a
chat line). The pace of a player's shots is the client's: it counts the table's cast time
(13 or 15 tenths) down by frame time alone. In 1453 the attack speed factor changes only
the interval of the automatic attack, so nothing the server sends shortens a draw.

Flight range validation retains the paid launch position after movement; damage
and ordinary monster defenses remain unchanged. Independent arrows may hit the
same close/large body, separate bodies or nothing. The server does not force all
three/five arrows onto the selected target or approximate a volley with AoE.
Exact mesh/terrain collision remains the unchanged client's responsibility; no
new server3D projectile simulation or client patch is claimed. Tickets expire
after the existing inferred5seconds; a64-active-volley guard and overlapping-index
refusal are bounded local safeguards before payment. Zone transfer clears tickets.

Sprint's original recast60 means six seconds, separate from its ten-second
150percent speed buff. Swift has600seconds/150percent; Light Feet10seconds/
200percent. Recast while a refreshable buff is active is allowed after its own
cooldown. Categories, expiry and remaining time persist through reconnect.

Mage35/54/57 scrolls are ownership requirements, not consumables. Master2 scrolls
379063000..379066000 remain in the bag; respective class stones
379059000..379062000 are consumed. These follow the owner's1453 correction,
supported by the reference's separate required-item/class-stone paths. Missing
requirements roll back costs. Potions retain their own consumption/cooldown rules.

## Damage, equipment and durability

Rogue5/10percent drains use the target's **current** HP, with integer truncation,
matching supplied1453 `MagicInstance::ExecuteType3` direct type9 below100.
The server keeps32-bit actual damage and credit, so32767 does not cap these
percentages. The native NPC HP packet has full32-bit maximum/current HP but a
signed16-bit display delta; that field alone is bounded. Large drains also send
a system notice reporting the full damage. Ordinary physical damage caps and
other spell/recovery mechanics are unchanged.


Basic R starts from Open-KO PlayerMySelf::AttackableDistance:
weapon reach + (player radius + target radius)/2. At the owner's request, multiply
that sum by1.20 and apply a3m minimum, then add0.15m packet-rounding tolerance.
Model radii are recovered
from original NPC_Looks/UPC_DefaultLooks joint assets using the frame-zero
joint transform bounds, matching N3Chr::Init/FindMinMax/Radius, N3Joint::Tick/
ReCalcMatrix and N3AnimKey::Load. The target radius is multiplied by packet
spawn size/100, matching GameProcMain's NPC ScaleSet. Skeleton parsing bounds
names, key counts and hierarchy depth; invalid/unavailable radii are logged and
retain the previous2m body fallback. No reference assets are modified or stored
in Git. A0.15m tolerance covers the two positions' decimetre packet rounding.
The server keeps its horizontal distance check with the bounded moving-melee
forecast handling below. Type6 player forms use their original model and size
in place of the human race radius. This change
applies equally to ordinary/admin basic attacks, not to skill-range formulas.
Troll King appearance1701/scale240 has about6.41m reach with a1m dagger on race2,
before rounding tolerance. Small targets still allow at least3.15m.
Regression compares the same skeleton at sizes100/240 and rejects targets
beyond their respective reach, plus animation keys and malformed skeletons.

### Range, height and line of sight (WORLD-09)

Known 1453 server behavior: every range test (`isInAttackRange`, area radius,
loot, NPC interaction) is a flat 2D x/z distance; height is never compared, and
map validation only bounds-checks coordinates. Players get a base 15 m
allowance plus the skill range (type 1 also adds weapon reach; type 3 uses the
skill range, or weapon reach when zero); type 2 uses weapon reach plus the
flight add-range with no base allowance. Neither the 1453 GameServer nor the
AIServer has any line-of-sight, wall or terrain check for attacks, skills or
monster targeting.

The only blocking in the original game is native client-side: the Open-KO
client source refuses targeted and area skills when its object/shape collision
test between caster and target hits a wall (the "blocked by object" message),
and uses collision for movement and projectile effects. The server never sees
such skills, so no server rule exists or is needed. RE-KO therefore adds no
LOS rule (matches 1453); inventing one would diverge from the original and
conflict with monsters walking through walls (no terrain pathfinding).

RE-KO ranges are 2D as well (positions are compared on x/z only; a regression
covers height and zone). Basic attacks keep the tighter skeleton-radius reach
(owner-approved). Skills on the generic skill path (`magic.rs`: melee type 1
skills such as rogue Jab/Thrust/Spike and warrior strikes, and type 3 drains)
use the 1453 shape instead (`magic::skill_reach`, owner request 2026-12-07 so
melee skills land while circling a target; logged refusals were 5-10 m against
the old ~5 m limit): 15 m + skill range (weapon reach when 0; 15 m for type 3)
+ weapon reach for type 1, plus the 2 m body allowance against monsters or the
4.5 m PvP slack. Weapon reach is RE-KO metres, so this is tighter than 1453
(about 17 m with a 1 m dagger against 1453's ~35 m). Mage, priest and item
skills keep their own spell-range checks. Unverified: whether the
1453 client binary applies the same object-block test as the Open-KO source.

### Moving melee and false misses

Native-client testing exposed a separate stale final-stop failure after the
forecast changes. On an Orc Watcher, authoritative player coordinates were
(80.0,389.2)m while live client memory stayed at(79.6715,387.9647)m. Both sides
agreed on the target at(78.8,385.8)m. The server consequently checked3.61m while
the client checked2.33m; repeated stationary R packets were rejected. This was
an unreported final player displacement, not a target-radius mismatch. Its exact
client frame-order cause is unconfirmed.

The isolated client now synchronizes a changed position through native MOVE
before sending R; see client-startup. Server movement validation, model reach,
attack cooldown, damage and resource rules remain unchanged. The owner reports
R appears repaired, corroborated by successful post-fix Orc Watcher and other
NPC hits. Broader LAN/latency coverage remains open; unpatched original clients
do not receive this isolated-profile correction.

Native moving06 packets describe NextPos(PACKET_INTERVAL_MOVE), while stop
packets report the current position. Open-KO GameProcMain::MsgSend_Move and
GameDef.h corroborate the1.5-second forecast interval; original captured movement
shows the same lead. At Light Feet speed, treating that endpoint as the current
position rejected a near-target Spike with a13.9–15.8m apparent distance.

After movement passes the existing speed/time/distance envelopes, retain a
bounded segment ending at that report. Its trailing length cannot exceed the
reported allowed speed times1.5seconds. Advance its starting point with elapsed
time and choose the closest point to the target only for basic R and the current
melee-skill path. After1.5seconds, on stop, zone change or mismatched report, use
the ordinary reported position. Sideways distance is not expanded; rejected
movement cannot replace the segment. Persistence, visibility, loot, projectiles,
damage and payment-before-hit rules retain their existing rules.
AI observation uses the elapsed current point instead of chasing the player
forecast endpoint. This is a
documented compatibility inference for native forecasts, not a recovered full
retail movement simulation. Socket/SQLite R regressions cover moving hits,
stopped/sideways refusal and no resource charge on refusal; Spike108655 now
lands in all three cases under the wider skill reach and is refused, uncharged,
beyond it.

Current basic NPC attacks do not roll a random hit/evasion miss: result0 also
represents range/target/cooldown refusal. The reported R capture shows repeated range
refusals on the same target. Native00479BD7..00479CA0 subtracts half the sum
of radii before serializing distance at0069E550, so its reported0.9m is a surface
distance and cannot be directly compared with a6.83m center distance. Do not
trust that client-provided distance to bypass server reach. See the NPC
movement notes in world-services. No new accuracy multiplier is applied. Supplied1453
Unit::GetHitRate has probabilistic tiers; complete retail accuracy sampling
remains separate from the current physical damage path.

Class/weapon coefficients come from the local coefficient export. Physical
hits use source-backed attack/armor/hit/random paths and original skill values.
Equipped Item_Ext columns30..34 contribute STR/STA/DEX/INT/CHA (magic power),
35/36 add direct HP/MP,37..42 add the six resistances, and10/11 add accuracy/
evasion percentages. These are zero-based original1453 columns, corroborated
by Open-KO's __TABLE_ITEM_EXT and supplied1453 User::SetSlotItemValue.
Item_Ext poison/curse are reordered to the native curse/poison packet fields.
Primary bonuses stack with timed stat buffs before AP, HP, MP, weight and
hit/evasion calculations. Direct HP/MP bonuses are added before existing caps;
item stat bonuses remain at zero durability, while existing broken-item
damage/armor handling remains unchanged. Supplied1453 SetMaxHp/SetMaxMp and
SetUserAbility corroborate these contribution paths.

Mage spell and elemental-arrow magic-power reads include effective bonuses
without truncating the total to a byte. Login sends base/bonus byte pairs;
equipment/buff updates send the existing u16 bonus fields. Source MYINFO in
User::SendMyInfo and Open-KO GameProcMain corroborate these layouts.
Weapon-defense reductions, elemental weapon effects and full PvP equipment
behavior remain incomplete.

### Equipment drains

Known 1453 `SetSlotItemValue` collects each equipped item's HPDrain, MPDamage
and MPDrain percents (client Item_Ext zero-based columns25..27; they match the
1453 item table), and `GetDamage` applies them to physical hits. `item_drain.rs`
sums all equipped items and, after each damaging basic attack, physical skill,
archery hit or staff (magic) skill hit, returns that share of the damage dealt
as HP and MP, capped at the maxima, with native `17`/`18` updates and the skills
save. MP damage burns that share of a player target's MP (monsters have none).
Misses, zero damage and dead attackers gain nothing. Staff skills are an owner
extension: the 1453 magic damage path applies only elemental item bonuses. Imported NPC stats and timed AC/max-HP modifiers affect their damage
and effective maximum without overwriting prototypes.

Supplementary2086 magic damage at00940640 uses charisma/186,
230/(resistance+250),0.85base+0.30random, the charisma-above86 bonus and staff
contribution0.8*staffDamage+trunc(staffDamage*level/60). Non-mages use reference
magic power60. Do not claim these supplementary formulas prove untouched1453
retail equivalence. The supplied server discards its weather damage adjustment.

Known 1453 `ItemWoreOut(ATTACK)` runs only for a landed basic attack (and
mining): it wears equipped non-shield weapons by trunc(sqrt(damage/10)) against
monsters and players alike. In 1453 no skill wears the weapon; Open-KO 1298
also wears it on Type 1/2 skills against monsters. Owner rule (beyond 1453):
offensive skills (physical, archery, staff and elemental/area magic) wear the
weapon once per cast by the same formula using the strongest hit, so a nova over
many monsters wears it once; drains and periodic ticks do not wear. Misses do
not wear. Durability persists and
repair recalculates attributes. Broken equipment halves its item contribution
following older Open-KO; exact1453 equivalence remains inferred.

Known 1453 `ItemWoreOut(DEFENCE)` wears the victim's helmet, pauldron, pads,
gauntlets and boots (not shields or accessories) by the same amount when a
monster melee hit or a player's basic attack lands; monster spells and player
skills (including elemental and area magic) do not. Broken items are skipped and durability stops at0. The wear
commits in the hit's save transaction, sends native `38 slot durability` and
refreshes attributes only when the stats change.

Wear amounts use the calculated damage before absorption and the
remaining-HP clamp, as known 1453 behavior passes the computed damage to
`ItemWoreOut`; a killing blow therefore wears as much as any other hit.
Admin one-shot basic attacks on monsters still wear only by the HP removed.

Damaged looks: the native client (Open-KO `CPlayerBase::DurabilitySet`, same
constants in the 1453 executable) draws soft dust when
`durability*100/max` (integer, max = base + extension durability) is at most
70 and hard dust at most 30. Known 1453 servers send `WIZ_USERLOOK_CHANGE`
(`2D id:u16 slot:u8 item:u32 durability:u16`) to the region, excluding the
owner, when wear enters the 65-69% or 25-29% 5%-bucket. RE-KO instead sends it
whenever a visible slot (helmet, pauldron, pads, gauntlets, boots, both hands)
changes client tier, which covers those transitions without missing jumps over
a bucket. Monster melee, PvP basic hits, weapon wear, Armor Break rolls, Magic
Hammer and (owner rule; 1453 sends nothing here) NPC repair all broadcast the
change, so repair restores the normal look. The owner's client already reads
its own durability from `0x38`.

### Equipment elemental and mirror bonuses

Known 1453 `SetSlotItemValue` stores each equipped item's FireDamage,
IceDamage, LightningDamage, PoisonDamage and MirrorDamage; client Item_Ext
zero-based columns 21..24 and 28 match the item table (checked against
Dagger(+1) variants and a shield). `GetMagicDamage` adds each element as
`amount - amount * min(resistance, 200) / 200` to the hit, using the target's
matching resistance (fire, cold, lightning, poison). RE-KO sums the equipped
values in `combat::Stats` (`elemental`, `mirror`) and adds the bonus to landed
physical hits, archery and staff (non-raw) skill hits on monsters
(`monsters.rs`) and players (`pvp.rs`; before the PvP halving). The supplied
server also adds it on a missed basic hit; RE-KO does not. Mirror returns that
percent of the damage taken to the attacker: player attackers (added to the
Mage Armor reflection; a reflection kill uses the same kill credit as Mage
Armor) only; monster attackers take nothing (owner decision 2026-12-04). The supplied server applies the
mirror to the wearer's own hits (an apparent bug); RE-KO follows the item
description. Item tables have no XP bonus column: 1453 XP bonuses come only
from set items and buffs; Valkyrie costumes keep their own monster EXP bonus.

**Armour sets.** Known 1453 server behavior (`SET_ITEM`): worn pieces whose
item-table race is 100 or more form one set per race (such a race is only a set key:
equipping follows the class rule, as the known 1453 equip check never tests race), keyed
`race * 10000` plus helmet 2, pauldron 16, pads 512, gloves 2048, boots 4096
(slot values 7, 5, 6, 8, 9 of the client item table). The key exists in the
table only for the combinations the data defines, and its bonus is added on
every stat recompute (equip, unequip, relog) regardless of durability.
Migration `022-armour-set-bonuses` stores the 416 armour rows as `SET_ITEM`
reference rules and `combat::Catalog::set_bonus` adds AC, HP, MP, the five
stats and fire/ice/lightning/poison/magic/curse resistance, so the stat
packets show them. In the data every armour set row has zero XP, coin, AP, NP,
weight and class-percentage columns, so those are not modelled. The other 125
rows are keyed by single item ids (Valkyrie costumes, already handled in
`costumes.rs` with the same values, plus a few necklace and glove entries
whose use is unconfirmed); only the costumes are applied.

## Recovery

For level L and maximum MP M, supplementary2086 native00A5A650 gives:

- Standing MP: truncate((L*(1+L/60)+1)*0.2+3).
- Sitting HP: truncate(L*(1+L/30))+3.
- Sitting MP: floor(5*M/(L+29))+3.

The source checks whole seconds strictly greater than five, giving the current
six-second cadence. Dead characters do not regenerate; there is no offline
catch-up. Master mage110/210 below30percent MP gets the reference120percent
recovery multiplier. Exact untouched1453 regen remains inferred.

Positive stat allocation preserves current HP/MP rather than silently filling
them; synchronize current and maximum values together. Level-up and supported
max-HP buff application have their own source-backed refill behavior. HP Booster
applies its initial recovery and two-second ticks while standing too.

Monster recovery follows supplementary2086 native0060F970/0062E826:5percent
maximum HP after strictly more than ten seconds. Dead mobs do not regenerate.
Training targets deliberately respawn quickly for testing; those timers are
not historical monster schedules. `hurt N` is restricted to the reusable
character_privileges admin flag and clamps at1HP.

## PvP combat and 4-class skill behavior

Player-vs-player combat (`pvp.rs`) covers Arena 48 pits (excluding the safety
lobby), Colony Zone / Ardream (71/72) and war zones (31, 61..69), enforcing
hostility and party/clan safety. Kill NP is credited in one helper
(`pvp::credit_kill_in`) for direct hits and for deaths from a player's damage
over time (the last tick's caster, if still online in the zone): known 1453
values Colony Zone +64 / -50 and Ardream +32 / -25, Border Defence War rooms
+16 / -12 (owner rule: half of Ardream), running wars their own values; a victim
with 0 NP gives none. A killer in a party splits as known 1453 `LoyaltyDivide`:
1453 counts every online member with no range or zone check; owner rule
(exploit guard) counts and pays only online members in the killer's zone. Each
living counted member gets `(3 * base - 2) / 8 + 2 * (8 - members) - 1`, and the
victim loses the full amount. The same helper counts war casualties, BDW kill
score and kill-opponent quests. Dying to a player's DoT uses `Killer::Player`
(only the 1% enemy-homeland loss). Mana drains only take MP and cannot kill; HP
drains are ordinary hits. An attacker killed by Mage Armor reflection is the
armor owner's kill through the same helper (NP, war count, BDW score, quests)
and takes the `Killer::Player` death loss. Physical
PvP hits use `attack * 200 / (ac + 240)` and `/2` scaling, magic hits use `/3`
scaling, and Master `Absoluteness` (-10%) / `Matchless` (-15%) apply in both
PvE and PvP. Type 1 `AddDamage` comes from primary1453 `MAGIC_TYPE1` rules
(migration008, `world_reference_rules`); client `Skill_Magic_1.tbl` omits that
column (its column4 is `Delay`). These values match every player-class tooltip
that states a flat bonus. Transformation skills301002/301003/301006 have0 in
the export but their tooltips state +50/+50/+200, which the server uses. The
former supplementary2086 CSV path changed the bonus of32 skills (for example staff +250,
Piercing +50, and no bonus for Blow Arrow, Blinding, Beast Hiding or Shock Stun).

- **Rogue:** `Critical Point` doubles PvP physical AP and gives a 50% 2x proc on
  `Minor Healing`; `Blood Drain` / `Vampiric Touch` heal the caster; `Beast
  Hiding` grants 5s stealth on player hits; `Stealth` / `Hide` break on any
  damage and are countered by `Source Marking` (cat 26) and `Cat's` / `Lupine
  Eyes` (`WIZ_STEALTH 0x42`, party-wide for Lupine); `Armor Cancellation` (cat
  32) disarms weapon attacks and broadcasts `WIZ_USERLOOK_CHANGE (0x2D)` on
  apply and expiry; `Illusion` / `Concentration` (cat 9), `Smoke Screen` (cat
  20, moral 12), `Wild Advent` (`WarpType 25`), `Blinding` / `Blinding Strafe`
  (cat 21), `Ice Shot` (Cold-resist slow), and `Lightning Shot` (3s stun) are
  enforced.
  Stealth detection is client-side in known 1453 behavior: the server only
  sends `WIZ_STEALTH (0x42)` (`[1, radius]` for Cat's / Lupine Eyes, `[0, 0, 0]`
  to reset) and the native client reveals stealthed enemies itself. The server
  therefore re-sends the state on first world entry, after a zone change and on
  respawn or resurrection (`magic::detection_packet`), broadcasts the
  invisibility reset when a zone change ends Stealth, and strips stealth from
  every enemy-nation player selected by any area Type 4 curse (Smoke Screen,
  priest area curses), even when Counter Curse blocks the curse
  (`pvp::strip_area_stealth`, observers see the reveal). A basic attack drops
  the attacker's stealth before the target is resolved, hit or miss. Not done: Secrecy
  (Type 9 state 5, party hide) has no handler in the known server, and
  stealthed players are not marked for observers entering range later (the
  known server does not either).
- **Attack timing and hit rolls:** As in known 1453 behavior, a basic attack
  reporting an interval below the unbuffed right-hand weapon table delay + 10
  (empty-handed 100) is dropped silently; mages are exempt. The native client
  reports exactly that table value (captures show delay + 10), so speed buffs
  and curses never affect this check; the buffed delay only paces `next_attack`.
  The reported distance stays unenforced (surface distance, see above).
  Basic hits roll the attacker's hit rate against the target's evasion with
  the `GetHitRate` tiers (players: combat stats; monsters: known 1453
  `sEvadeRate`, migration 024 `MONSTER_EVADE`; monsters without data never
  miss). A miss reports `ATTACK_FAIL` (0) and deals no damage or wear.
  Concentration never misses; Illusion scales accuracy to 30%. Type 1/2 skill hits roll too (`pvp::skill_lands`): a non-zero Type 1
  `bHitType` or Type 2 `bHitType` 1/2 lands when a 0-100 roll is below
  `HitRate`; otherwise the caster's accuracy against the target's evasion
  (players and monsters) is scaled by `HitRate/100` through the same tiers.
  Concentration never misses relative rolls, Illusion's 30% applies; monsters
  without evasion data keep landing relative rolls. A miss loses only the
  physical part (Type 1 flat bonus and elemental parts still land, as in known
  1453); zero total damage replies with the `-104` "missed" status in the
  effect packet, like the arrow miss. Drain skills do not roll. Great
  success does not raise basic damage in PvP/PvE (known server only raises
  great-success damage for NPC attackers). Cast timing: the 1453 server does
  not validate cast duration; the Rust server keeps its bounded pending-cast
  tickets and does not add cancellation rules the native client cannot meet.
- **Mage:** Staff `[1, 3]` skills enforce the 700ms 1453 request interval;
  `Instantly Magic` (cat 23) skips both cast time and cooldown on the next
  spell; `Fire` / `Static Thorn` (`direct=8`) absorb HP on player hits; Mage 75
  Armor (cat 25) reflects flat unreduced 2000 damage in PvP (owner requirement)
  and 25% resistance-scaled damage in PvE; Lightning spells roll PvP stun (cat
  47); `Freezing Distance` echoes `31 02 FLYING` to preserve client cooldown;
  `Vampiric Fire` syncs victim MP and `Minor Resist` refreshes victim combat
  resistances immediately.
- **Warrior:** `Binding` / `Provoke` (Type 7: aggro on monsters; on hostile players only the known 1453 table damage of 10 raw HP, no hold or taunt, Provoke hitting every hostile player in range), `Descent`
  (`WarpType 25`), `Sacrifice` (`hp >= 10000`, self-lethal party heal), `Exceed
  Break` (`direct=13`, 50% chance -1000 armor durability in PvP), `Shock Stun`
  (3s PvP/PvE stun), and `Leg Cutting` / `Scream` slows (not overwritable by
  `Sprint`) are enforced.
- **Priest:** `Gate` (Type 8), `Clear Mana` / `Sweep Mana` / `Discountis`
  (`direct=2` MP burn in PvP / raw HP in PvE), `Massive` / `Subside` / `Slow` /
  `Confusion` (cat 4/5/7 with signed stat penalties), `Superior Parasite`
  (boss-immune), `Sleep Wing` / `Sleep Carpet` (Type 7, monsters only), `Bless
  of God` (20m range), `Curse Refraction` (cat 30), `Elysian Web` (cat 27,
  moral 11, -30% magic damage), and `Resurrection` (Type 5 kind 3, moral 25)
  are enforced. Resurrection needs the MAGIC_TYPE5 `NeedStone` count of Stones
  of Life (379006000; 4 / 10 / 30 for love / grace / favors) in the priest's
  bag and takes them from the priest (owner rule; known 1453 behavior took
  them from the dead player and gave the priest half + 1). With fewer stones
  the cast is refused and nothing is spent. Stone of Life has no
  self-resurrection.
- **Priest curses (hostile Type 4, moral 7/10):** Malice/Torment (cat 2 AC),
  Confusion (cat 7 stat), Slow (cat 5 attack speed 70%), Massive/Subside (cat 4
  attack 80%), Reverse Life/Parasite/Superior Parasite (cat 1 max HP) are
  stored as expiring player buffs in hostile PvP zones and feed
  `utility::effective`; `travel::clear_zone_effects` removes them on death or
  zone change. On monsters, cat 1/2 change max HP/armor, cat 4 scales physical
  and spell damage (`Mob::damage_percent`), cat 5 stretches the attack interval
  (`Mob::attack_delay`) for monsters, guards and towers, all until expiry.
  Confusion on a monster is accepted but has no effect: known 1453 behavior
  applies the stat buff to players only. Elysian Web (cat 27, moral 11) is an
  area friendly buff giving 70% of magic damage (ExpPct) in PvP and from monster
  spells; it needs a Stone of Priest. Curse Refraction (cat 30) follows known
  1453 server behavior for every hostile Type 4 curse on a player: 25% of
  casts reflect the whole curse (same skill and duration) onto the caster, the
  rest are blocked. A caster holding Counter Curse or Curse Refraction blocks
  the reflected curse, so it is never reflected twice. The 1453 server's own
  comment calls the 25% a guess. Not done: a monster's spell on a Curse
  Refraction holder is blocked, never reflected onto the monster (monsters
  have no matching modifiers for most player debuffs); curse `SuccessRate`
  (the 1453 server rolls it only for lightning stuns, never for Type 4 curses,
  so priest curses always land). Sleep (Type 7) has no known 1453 player effect.
- **Scroll persistence:** Item-backed Type 4 scrolls survive PvP death/respawn
  and are suspended (`category + 100`) under same-category debuffs, then
  automatically reinstated with remaining duration on expiry or cure.
- **Death and respawn:** Lethal periodic damage sends `WIZ_DEAD (0x11)` to the
  victim and nearby observers. A saved dead character receives the same packet
  after world entry, following the supplied 1453 `CharacterSelectionHandler.cpp`.
  The native client then offers the usual `WIZ_REGENE (0x12)` path.
- **Periodic damage:** Poison Arrow, Poison Shot and Viper use the native
  Type 3 totals of 232, 463 and 691 before magic scaling and resistance.
  Blooding uses its 1,000 HP total over ten two-second ticks. The attacker
  receives their own `WIZ_TARGET_HP` damage entries while the victim receives
  HP changes and the native poison or periodic-damage status. PvP attribution
  stays with the original live player session. Ending or curing a hostile
  periodic effect sends `31 05 C8` (Type 3 expiry) as well as the applicable
  status clear, following the supplied 1453 `User.cpp::HPTimeChangeType3`.
- **Warrior and Rogue control:** Leg Cutting uses the native 50% speed for
  10 seconds. Repeated hits within the same slow do not renew it. Shock Stun
  stops movement, attacks and skills for three seconds. Smoke Screen uses the
  selected ground area and disables targeted attacks on players for 10 seconds.
  The skill retains its native Stone of Rogue requirement. The native `31 04`
  projectile cleanup after impact is acknowledged silently.
- **Warrior resources and damage:** Pain Killer spends 100 HP for up to 200 MP.
  Blade of Hate uses the 1453 Type 3 base of 150 and Quake uses 500 with a
  10 m radius. Both go through CHA, magic resistance and PvP magic scaling.
  Exceed Break uses the supplied server's 50% chance and the native 1,000
  durability amount against one equipped armor slot. A successful roll sends
  a native durability update. The supplied code has a different wear rule.
- **Priest attacks:** Priest weapon attacks use the 0.010 first AP term from
  `User.cpp`. Type 1 adds its flat bonus after physical PvP
  reduction, using the `ExecuteType1` PvP divisor. The original Helis row and
  tooltip specify 250% and a flat 400 before that divisor. Actual damage still
  depends on the Priest's STR and equipment and on the opponent's defenses.
- **Monster aggro:** `npc_ai.rs` tracks per-attacker damage and switches aggro
  to higher-threat attackers (following 1453/Open-KO `ChangeTarget`).
