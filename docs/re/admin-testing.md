# Administrative combat and native GM movement

For a one-page list of every command, see [chat commands](admin-commands.md).

The sole privilege source remains `character_privileges.is_admin`, scoped by
account/character slot. Names, account names and client authority requests cannot
grant this role. No new per-feature permission flags or automatic grants exist.
The offline admin tool grants and revokes it (character Overview tab, offline
characters only); the server picks it up at the character's next login.

## Basic attacks and monsters

Successful admin basic R attacks apply 30,000 physical damage, clamped to the
target's remaining HP. Life, attack delay and target validation still apply.
Basic attacks use weapon reach plus half the sum of the player's original
skeleton radius and the target's radius scaled by its spawn size. This applies
to normal and admin characters equally, with the owner's20percent multiplier,
3m minimum and0.15m rounding tolerance; see [combat](skills-combat.md).
The old fixed2m body allowance rejected native large-boss R attacks (observed
on Troll King). The supplied source's generous15m base is not used as a substitute
for model geometry. Skill range handling remains separate. Admin hits still
reject targets beyond their bounded model-based distance.
All weapon classes can use this testing override; skill damage is
unchanged. The normal monster hit/death pipeline handles HP, damage contribution,
loot, XP, quest credit, respawn and weapon wear. Ordinary characters retain the
existing formulas and weapon restrictions.

Source: supplied1453 `GameServer/Unit.cpp::GetDamage` has a GM-only normal-hit
override (`m_nGameMasterRHitDamage`). 30,000 is the owner's requested testing
value. `AIServer/Npc.cpp` excludes GMs during target search and attack handling;
Open-KO's corresponding AI is the corroborating reference.

Each character tick refreshes the cached role from SQLite before AI observation.
Admin players are ineligible for both proximity aggro and damage retaliation;
existing targets are released. The delivery path also discards queued monster
strikes after promotion, preventing a previously queued hit from doing damage.
Revocation restores normal combat without reconnecting. Missing roles default
to normal behavior. These policies do not block explicit admin `hurt N` testing.

## Native collision bypass

The world-entry authority byte now maps tagged admins to GM0 and normal players
to1. Native1453 `006A0BC8` stores it at player+0x4F8. Collision checks read that
field: `0047D30C` skips the player collision block for GM0, and `0047DDEB`/
`0047DDF3` bypass a shape-collision rejection for GM0. Additional slope checks
in the same routine are similarly authority-gated. Open-KO
`Client/WarFare/PlayerMySelf.cpp::CheckCollision` corroborates the GM exclusion
from object/player and slope checks (`AUTHORITY_MANAGER=0`).

This activates the existing client behavior through the native snapshot; no
EXE changes or process-memory patches. Server speed/distance limits remain in
place. It is not free flight or permission to change zone IDs. The native
authority is sent on entry, so role changes need reconnecting to update client
collision behavior, even though server combat permissions refresh live.

GM characters default to hidden from normal players but visible to other GMs.
Use All chat (bare command, because unknown slash commands can be swallowed by
the original client):

```
gmvisible on
gmvisible off
gmvisible status
```

The override applies only to this session and resets on disconnect. Every command
rechecks the database role; ordinary/revoked characters cannot use it. Server
region, presence and detail-request filters withhold hidden GM records entirely
from normal viewers. Existing viewers receive OUT/IN updates immediately when
visibility changes. This does not remove existing party/clan roster information.

Permitted remote player07/16 records use visible authority1. Original1453 hides
normal-looking remote GM0 characters and excludes them from selection
(00487646,0048876D,004895E8); authority0 cannot provide mutual GM visibility by
itself. Local0E still sends GM0 and all server permission, damage and AI checks
remain tied to character_privileges. No client patch or privilege-data change
is involved.

An automatic overhead GM label has not been verified for this original build.
Texts_us row7807 says GM, but corresponding Open-KO text_resources.h labels it
IDS_GM_CMD_CAT (the command-window category), not an overhead title. The examined
original strings/assets and matching player rendering sources do not establish a
separate GM-label packet or flag. Do not repurpose clan/ranking fields, rename
characters or claim later-version GM badges are supported1453 behavior.

Tests cover armor-independent admin damage, delay/range checks, remaining-HP
clamping, revocation, ordinary hits, passive/aggressive AI exclusion and queued
damage suppression. A packet test verifies the authority byte is the only
changed world-entry field. Native scenery walking still needs gameplay testing.

## Summoning monsters

Admins can also change zones through ordinary All chat:

```
zonechange
zonechange 71
zonechange Colony Zone
zonechange aradon
```

Exact names/aliases or IDs teleport to the character's nation town coordinates.
Partial text lists matching names and IDs privately without moving; `marad` and
`aradon` both find Moradon21. Names ignore case/spaces; `Maradon`, `Ronark Land`,
`Karus` and `Elmorad` are accepted aliases. An empty query lists configured zones.
Only source town rows with installed original-client maps are offered. The command
rechecks the database admin tag, requires a living character outside loading and
saves before the normal native zone-loading handshake. It bypasses ordinary
testing level/nation/entry fees without changing normal gate policy. Same-zone
selection uses the native warp; no client patch is involved.

Use normal/all chat on a database-tagged admin character:

```
spawn 803
spawn Rabid Bandicoot
mobfind harpy
mobfind 2 harpy
+monsummon 2201
```

Use bare `spawn`/`mobfind` or `+monsummon` in this client. Open-KO UIChat forwards
slash text to GameProcMain::ParseChattingCommand instead of ordinary chat; its
unknown-command branch sends nothing. Observed1453 captures likewise contain
the bare attempts but no `/spawn` attempt. The server also accepts slash forms
if delivered, but that does not register a new local client command. Prefix-only
server recognition previously let bare attempts fall through to ordinary chat. A socket
regression now routes that exact captured packet through the game dispatcher
and checks the actual spawn event and private notice.

`spawn` accepts a prototype/database ID or case-insensitive name (spaces allowed;
quotes optional). Exact names take priority; a unique substring is also accepted.
Duplicate names show matching IDs without spawning anything. `mobfind` searches
all containing names,12 results per page; an optional page number comes first.
Results and errors are private native chat notices. IDs are prototype IDs, not
the temporary entity IDs shown after summoning. `+monsummon` is a source alias.

The supplied1453 ChatHandler::HandleMonsterSummonCommand and
GameServerDlg::SpawnEventNpc supply the reference: summon one monster at the
caller's position in their zone, without respawn. RE-KO uses MONSTER_TEMPLATE
rows imported from full K_MONSTER, not just prototypes with ordinary map spawns.
The importer copies appearance, size, stats and resistances; existing AI,
MONSTER_REWARD and drop tables continue to determine behavior/rewards. Existing
loot rates are untouched. The loot level lookup additionally fills otherwise
missing prototype levels from the catalog, preserving existing map-derived values.

Original-client model/skeleton asset availability and template validity are
checked before insertion.
Complete `.n3chr` files supply their own root skeleton, matching native character
initialization. This covers Felankor6200 even though its table's joint/animation
fields are reversed; the original files remain unchanged.
Private-source entries without a1453 model return an error rather than spawning
an invisible replacement. No client files are modified. Summons join the normal
region event, combat, death, loot, XP and quest paths. They exist until killed or
server restart; they never alter permanent spawn rows. Entity IDs30000..32767
skip reserved map/NPC IDs and existing entities; dead IDs are not reused within
the same run, avoiding stale-target/loot identity collisions. Exhaustion returns
an explicit restart notice. Permission is rechecked in SQLite for every command.

Offline setup: the monster catalog comes from the world template. Provisioning
tools are not part of this repository. The import only upserts
MONSTER_TEMPLATE rows in world_reference_rules. The CSV remains external.

## Natural boss status

Type `bossstatus` in All chat to list this zone's natural rare bosses, or
`bossstatus Talos` to filter by name. Admin-only notices show the selected spawn
coordinates while alive, or the remaining six-hour timer after death. Each server
start resets timers and spawns one boss per configured boss/zone pool. Manual
`spawn` summons are separate one-life entities and do not change these pools.

## Coordinate teleport

In All chat, type `teleport 445 555` (or `tp 445 555`) to warp within the
current zone using displayed map X/Y coordinates. Commas and decimal coordinates
are accepted, for example `teleport 445.5,555`. The second map coordinate is the
server's horizontal Z; height is resolved by the native warp/terrain behavior.
Protocol coordinates support0..6553.5m at0.1m precision; this does not guarantee
every destination lies on playable terrain.

Each request rechecks the character's database admin role and requires a living,
entered character outside zone loading. Save failure leaves the current location
unchanged. The shared Town relocation path saves before native WIZ_WARP0x1E,
clears stale cast/NPC/sitting/movement state and immediately refreshes regions.
Supplied1453/Open-KO `User::Warp` is the packet/coordinate reference. Use bare
commands: the original client may intercept unknown slash commands locally.

## Player teleport

`goto <name>` (or `tpto`) moves the admin to an online character; `summon
<name>` (or `tphere`) brings that character to the admin. Names are
case-insensitive; offline, dead, zone-loading or own names are refused. Both
work across zones: the same zone uses the coordinate-teleport warp, another
zone the normal zone change, and the destination is saved first. A summon is
queued and applied by the summoned player's own connection on its next tick
(a notice in the same zone; a zone change just loads); a pending summon is
dropped if they die or relog first. The last admin's summon wins. Event zone rules
still apply afterwards, so a player summoned into a closed event zone is moved
out as usual.


## Scheduled events

`op event start temple 70` opens the 60-80 Forgotten Temple sign-up at once;
talk to Iris in Moradon to enter, then `op event advance temple` closes sign-up
and later skips to the next wave. `op event start lunar 61` opens a war; admins
bypass zone eviction and enter with `zonechange`, and admin basic attacks kill
keepers quickly. `op event result karus` decides a war, `op event start siege`
plus `op event advance siege` begins a siege battle, and `op event stop <event>`
aborts without rewards. Rules and schedule data are in [events](events.md).

## Chat operations

A character with the database administrator role can enter these commands in All
chat. The dispatcher checks the database role before interpreting staff commands.
For other characters, text such as `tp`, `spawn 803` or `op announce hello`
follows normal All chat routing.

```
op players
op players 2
op kick CharacterName
op announce Server maintenance in five minutes.
op mute CharacterName 10
op unmute CharacterName
op ban CharacterName 7d botting in Moradon
op ban @accountname
op bans
op unban CharacterName
```

The roster is private to the operator. It shows the number of online characters
and up to five names per page, each with their zone ID or loading status.
`op kick` closes the named character's game connection and runs normal session
cleanup. That account can sign in again. Use the native logout menu for
voluntary exits so the client can send its final skillbar save.

The supplied 1453 console implements name-based disconnect and online counts in
`ChatHandler.cpp` through `HandleKillUserCommand` and `HandleCountCommand`.
Open-KO's `User.cpp::CountConcurrentUser` corroborates the count concept. The
paged roster and the in-game operator commands are local tools using the
existing staff role and system notices.

Announcements appear as server notices to players in the world across zones and
factions. Mute durations range from 1 to 60 minutes. Target an online character
by name to mute or unmute their account. A mute applies to normal, private, shout, party,
clan and alliance chat before any shout mana is spent. Server commands still
work. Mutes persist across reconnects and character switches until they expire,
an administrator removes them, or the server restarts. These are local operator
policies using the existing chat and privilege systems.

`op ban` stores an account ban in `account_bans` (SQLite, kept across
restarts). The target is a character name, online or offline, or `@account`.
An optional `<n>m`, `<n>h` or `<n>d` duration (up to 3650 days) or `perm` comes
next; without one the ban is permanent and the remaining text is the reason
(100 bytes). Re-banning replaces the earlier ban. The operator's own account and
any account with an administrator character are refused. An online character
of the banned account is disconnected through the `op kick` path. Login, game
login and character selection then refuse the account; see
[accounts](accounts.md#account-bans). `op bans` lists active bans (expired rows
are removed) and `op unban` lifts one.
