# Parties, clans and online players

## Online state and native packets

`social.rs` owns online-player snapshots and per-player notification queues.
Player IN/OUT uses native0x07; validated movement, equipment/class/clan changes
and region transitions update nearby clients. User-detail0x16 requests are bounded,
deduplicated and restricted to nearby online IDs. Zone-loading clients receive
world entries after loading completes. Disconnects clear presence and pending
invitations; selecting a character already active on another connection is refused.
Notifications flush before a new transaction and after processing/ticks, preserving
ordering between external party rewards and the player's own shop/loot replies.
Queued updates also wake the recipient's socket task immediately; remote effects
and vitals do not wait for the250ms character tick.

Accepted movement relays validated coordinates, signed speed and start/stop
flags, including a stop at unchanged coordinates. Snapshot synchronization no
longer invents a constant45-speed move for every changed position. Teleports
invalidate both sides' visibility caches and rebuild native OUT/IN and region
records even within the same region, without exposing hidden GMs.

Rotation: the client sends `[0x09, yaw:i16]` (yaw = radians x 100) when a
player turns. The server accepts it only from a live, entered player with
|yaw| <= 700, stores the heading on the session and hub copy, and relays
`[0x09, id:u16, yaw:i16]` to visible players (not the sender), at most one per
100 ms per player (extra packets only update the stored heading). The native
user IN record has no heading field, so players entering view face their
default direction until the next turn. Sit/stand, death and class/gear changes
already refresh through OUT/IN. Standing emotes: the H window sends
`[0x29, 4, state:u16]`; the server accepts states 1-3 (greetings), 11-13
(provokes) and 14-15 (extra animations) from a live, entered, standing player
who is not stunned or frozen, and broadcasts `[0x29, id:u16, 4, state:u32]` to
visible players and to the sender (the client plays the animation only from the
broadcast, for any nation, and only knows states 1-3 and 11-13). At most one per 500 ms per player; nothing is
persisted. Not implemented: other region state-change packets, and heading
replay on IN.
The connection's online-player guard stays registered during zone loading.
Cross-zone travel explicitly removes the travelling character from its party
before the loading handshake, including pending invites/summons. Returning does
not rejoin. A departing leader promotes the next member when at least two members
can remain; a two-member party disbands. Same-zone warps/summons retain membership.
This follows primary1453 CharacterMovementHandler.cpp::ZoneChange's leader
promotion and PartyRemove path; it is separate from socket-disconnect cleanup.

`visuals.rs` collects server-produced attack08, level1B and validated magic31
cast/fly/effect/failure replies during actions/ticks. Only visible nearby
observers receive them; source IDs must match the actor, skills must exist in the
catalog and hidden targets stay hidden. Incoming requests, private resource/items
and client-claimed damage are never broadcast. Friendly recipients keep their
direct effect without a second observer copy. Primary1453 User.cpp::LevelChange
and MagicInstance.cpp region sends, corroborated by Open-KO GameProcMain's remote
level/attack/magic receivers, define these visual packets.

Target22 replies cover visible players, monsters and ordinary NPCs using native
ID:u16, immediate:u8, maximum/currentHP:u32 and delta:i16. Player target watchers
receive HP changes independently of party membership; noncombat NPCs use imported
HP. Monster snapshots share actual maximum/current HP and set immediate1 for
prompt bars. Target22's delta is personal: Open-KO/native client logs any negative
delta as damage dealt by the local player, with no caster field. Only the credited
character receives its own direct/DoT/curse HP loss; observers get delta0. Combined
DoT events retain separate owner portions. This changes presentation, not damage,
resource checks, XP or loot attribution. No extra periodic monster polling is added.
Source1453 User::SendTargetHP and Open-KO GameProcMain::MsgRecv_TargetHP corroborate
widths and echo behavior.

Native0D/1 builds the character snapshot; matching0D/2 confirms that the client's
world load completed. Stage2 requires a prior snapshot/entry and refreshes player
regions without reissuing the game-start acknowledgement, inventory, quests or
buff restoration. The previous stage1-only guard rejected this real follow-up.
Primary1453 CharacterSelectionHandler.cpp::GameStart distinguishes both stages.
On completion, refresh the viewer and nearby observers with native0x15 IDs;
region membership changes and town/respawn refreshes also send this list.
Include the viewer's own ID, as primary RegionUserInOutForMe does: the native
parser skips self and uses a self-only list to clear stale players, while count0
returns early. Native0x16 then retrieves missing records with no per-record
padding, as original0069C1D0/006A3D60 requires. Supplied custom GetRegionUserIn
prepends a zero byte that this original parser does not consume; do not copy it.
The three-client socket regression covers same/opposite nations in Moradon,
distant-player exclusion, stage ordering/replay and exact record consumption.
Remote equipment records contain chest, legs, head, gloves, boots, cape, right
hand and left hand, followed by the two costume entries. The native glove and
boot entries take equipment slots 12 and 13, as in supplied1453
`CharacterMovementHandler.cpp::GetUserInfo` and Open-KO `MsgRecv_UserIn`.

Native1453 parsers: player IN006A3D60, party006B47C0, clans006B8580, clan
creation006BB810, join006BC1C0, invite006BD3E0, member list005A3920 and loot
006B2C30. Open-KO `GameProcMain` corroborates packet semantics. Native player
IN has an extra byte before direction compared with Open-KO. Native party HP/MP
fields are16-bit, unlike the supplied private server's32-bit serialization.
GM visibility is filtered on the server for each viewer. A normal player receives
neither region IDs, IN/movement/equipment presence nor requested16 records for a
hidden GM; other GMs can see that GM. All chat command `gmvisible on` permits
ordinary viewers, `gmvisible off` restores hiding and `gmvisible status` reports
the state privately. Every command rechecks SQLite authorization. The override
is session-local, defaults to hidden and clears on disconnect or role revocation.
Membership changes emit native OUT/IN and complete viewer-specific region lists.
Remote07/16 records that are permitted use visible-player authority1.
Local0E retains GM0 for the owner's native collision bypass;
the server's character_privileges role remains unchanged. Original00487646..
00487666 skips remote GM0 rendering when normal abnormal-state1 is below5;
0048876D/004895E8 also exclude GM0 from selection. A read-only multi-client
inspection found the other player already in each native manager, with correct
IDs/nearby coordinates but authority0. Primary User.cpp::ResetGMVisibility
corroborates retail GM invisibility, while current Open-KO has commented-out
render exclusions and must not override original1453 behavior here. Keeping GMs
visible to authorized viewers is an intentional local display policy; it neither
revokes their server permissions nor grants privileges to other clients.
Player combat is described in
[PvP combat](skills-combat.md#pvp-combat-and-4-class-skill-behavior).

## Private chat

Normal All chat (channel 1, within 50m) and Shout (channel 5, same zone) deliver
to all entered players in the same zone regardless of nation, matching supplied
1453 `ChatHandler.cpp` (`Send_NearRegion` / `SendToRegion`); the native client
applies its own zone-based cross-nation language rules using the packet's nation
byte.

Select a player with the client's Whisper control, then send a private message.
The server selects characters by name regardless of zone. It delivers channel 2
only to the selected live session. The client applies its own language rules
across factions. Hidden GMs are unavailable to players who cannot see them.
Failed selections clear the previous recipient, and the server checks
availability again at send time. Recipients changing zones are unavailable
until they finish loading. Disconnects clear selections referencing the
departing session, so a reconnect requires selecting that character again.

The client's block-whisper toggle stops incoming private messages for the
current character session. It takes effect even for senders who already
selected the recipient. Staff chat mutes also block outgoing whispers. Server
packet tracing records lengths for private messages and omits their text.

Original 1453 senders at `0069ED14` and `0069ED8A` confirm `35 01` with
a 16-bit name length and `35 02` with a one-byte block flag. The selection
receiver at `0069C92B` reads a subtype, signed 16-bit status and 16-bit-length
name. Supplied 1453 `ChatHandler.cpp` defines success 1 and blocked -1,
and Open-KO's chat and target senders corroborate selection and channel 2.
Unavailable selections use status 0 and an empty name.

## Friends list

Native `WIZ_FRIEND_PROCESS` (`0x49`, `friends.rs`) is dispatched at `0069BC50`
to receivers `005A5480/005A56F0/005A58D0/005A5BE0` (sub 1..4); senders are in the
friends page at `005A4F90..005A53DB`. Names use a 16-bit length. Client to server:
`[49,1]` request list; `[49,2,count:u16,name*]` status poll; `[49,3,name]` add
(only a named online player); `[49,4,name]` remove. Server replies: sub 2
`count:u16, (name, sid:i16, status:u8)*` (status bit0 online, bit1 in party,
`sid -1` offline; the client adds unknown names, so this also answers sub 1);
sub 3 `result:u8` then, on 0, `name, sid, status` (1 error text 10400, 2 full
10401); sub 4 `result:u8` then name (1 error 10402, 2 not found 10403).

Known 1453 server behavior caps the list at 24, never pushes presence (the client
polls sub 2 on its own timer, so login, logout and party changes appear on the
next poll), and keeps names only. RE-KO stores `character_friends` per
(account, slot), so character deletion removes it. Duplicates, self and offline
or hidden-GM targets are refused with result 1; opposite nations may be added.
Alliance chat is chat type 15 (see Clan alliances); type 13 is command chat in the
known server and is no longer accepted.

## Logos's Shout and helmet visibility

Logos's Shout (`WIZ_LOGOSSHOUT 0x7D`, `logos.rs`) is reachable from the native
client. Using an item whose first effect is 504002 or 504007 (800075000 and
910143000, kind 255 charged items with 10 and 5 uses) opens a text box and sends
`[0x7D, 1, len:u8, text]` (1..=80 bytes, no terminator). The server consumes one
charge atomically (`consume_charges`, transaction committed before anything is
sent), refuses dead, zone-loading and chat-muted senders, and queues the banner
`[0x7D, 2, len:u8, "Name : text"]` for every online player. The requester gets
`[0x7D, 1, 1, 1]` ("registered as number 1") plus the `0x3D` count update, or
`[0x7D, 1, 0xFE]` (no item) / `[0x7D, 1, 0xFF]` (failed). The client's request
sub 2 (a different item family, effect 500122) is ignored. The native client
draws the banner itself; the server-side colour/queue behaviour of the original
is not known, so messages are delivered immediately.

Helmet visibility toggle (`WIZ_HELMET 0x87` in the supplied server source) is not
reachable: the native 1453 game-packet dispatch table covers opcodes 6..0x81, so
0x87 is dropped, and no client code sends it. The server does not implement it;
revisit only if a different client build is supplied.

## Player trading

Native0x30 supports request1, consent2, add3/other-add4, confirm5/other-confirm6,
complete7 and cancel8. Use the player's native Trade control while nearby.
Each player can be in only one pending or active exchange: both participants
are checked and reserved under the same Hub lock, so simultaneous or crossed
requests cannot create overlapping trades. There are twelve item offer slots
plus Noah. Both players must be alive, loaded,
within10m and visible to one another. Nations must match except in Moradon or
Forgotten Temple, as with existing zone social rules. Requests expire after60s;
active windows after10minutes. These are bounded local session policies.

Offers stay in the owner's saved bag/wallet until completion. Add validates
ownership, quantities, original item/extension and untradeable race20; IDs
at/above900000000 are excluded except the explicit Noah offer. Both confirmations
are required, and either confirmation freezes both offers. Final validation reads
both current inventories/wallets, removes both outgoing offers, then simulates
incoming stack merges, free slots, durability, weight and the2100000000 coin cap.
Native countable1 stacks cap9999; small-countable3 cap500. Nonstackable charged
packs transfer whole without merging; the native unit-count1 request moves all
remaining charges with that icon (Open-KO UIPerTradeDlg::ReceiveIconDrop). All four inventory/wallet writes commit
in one SQLite transaction; validation/write failure rolls everything back and
sends native failure plus a private reason to both players. Success sends incoming
item placements and final Noah; the trade UI owns its icon changes, with no duplicate
inventory snapshot. Session caches refresh from committed data before later actions.

Cancel, decline, disconnect, death, excessive distance and teleport discard offers.
Periodic timestamp41 and other read-only traffic do not cancel exchange. Cancel
captures record both participants, the reason and triggering gameplay opcode.
Other inventory/service/combat actions end exchange before dispatch; autoloot pauses
during exchange. External inventory/Noah notifications end it before applying their
update, preserving party loot rather than withholding rewards. No schema migration,
startup grant or persistent half-trade state is needed.

Evidence: supplied1453 GameServer/TradeHandler.cpp, Open-KO GameProcMain and
SubProcPerTrade, original1453 receiver006B5900 and item insertion00634170. Original
agree/add results are bytes; other-add includes a trailing u32 user-data length0.
Completion is success:u8,coins:u32,count:u16, then destination:u8,item:u32,
quantity:u16,durability:u16,user-data-length:u32 per incoming placement. The native
receiver consumes this tail unlike Open-KO1298; nonzero pet/user data is outside
the current item model. Ordinary nearby trade requests accept source four-byte
form or the native five-byte form with near-mode1; remote trade-board mode is
not implemented.

Local 1453 clients sharing one installation can miss the invitation dialog
while the sender reads the same UI asset. The server defers forwarding nearby
invitations by 150 ms. Other trade operations use immediate dispatch.

## Player selling merchants

Use the native Merchant control at level 20 or higher in Moradon, Luferson or
El Morad. A seller can advertise up to twelve listings with an optional
merchant message. The client sends the advert with its coordinates on chat
channel 14 after publishing the stall. The server relays it within the seller's
visible region. Nearby players select the stall and pay Noah per unit.
A sale preserves item durability and commits
both inventories and wallets together. Closing a stall, leaving the area or
disconnecting releases its reservations. Unsold stock stays in the seller's
saved inventory throughout.

Protocol evidence comes from the original 1453 capture and client receivers
`006C5670` and `006C6530`, with the supplied `GameServer/MerchantHandler.cpp`
as reference. Native `68/3` adds an item with the item ID, quantity, unit
price, relative bag slot and listing slot. Its request ends at the listing
slot. Normal stalls show the first four item icons over the character.

### Merchant bots

Owner rule: server-only merchants stand in the towns so a solo or LAN player
always has a market. Moradon has 30 (both nations), Luferson 6 (Karus) and
El Morad 6 (El Morad). A bot is a fake character with a name, look and gear but
no client, socket, account or database row. It sits in a published stall that
players open, list and buy from with the normal merchant packets, with the
advert (also relayed on chat channel 14) and the first four item icons shown.
Buying follows the player rules: the buyer pays, items arrive in the buyer's bag
atomically after capacity and weight checks, and the line shrinks or disappears.
The Noah paid to a bot leaves the economy.

There are 110 merchant bot stall spots: Moradon 70 (35 per nation), Luferson Castle 20
(Karus) and El Morad Castle 20.

Owner rule: how many bots of each kind stand is an administrator setting, 0 on
a new save: `op bots merchant <n>`, `op bots hunter <n>` and `op bots natural <n>`
(three independent populations; `op bots` shows all three). The counts are kept
in the runtime table `bot_counts` (created by the server, never part of the
world template) and survive restarts. Merchant bots appear or leave at once
(`merchant_bot::resize`): spots fill one zone and nation after another in turn
(Moradon Karus, Moradon El Morad, Luferson, El Morad Castle with the shipped
spots), so 4 bots already cover Moradon and both homelands, and a removed bot's stall closes
and its name is free again. Hunters scale every zone's head count down to the
setting (`Config::targets`, largest remainders); extra hunters walk to town and
log out without retiring (`parked`), stay on the bench and log in again first
when the count rises; new ones log in at most three per 5 s manage tick. Bots live in `Hub.bots`, never in `Hub.players`.
Ids 5940 to 9999 are reserved for server-only bots (`bots.rs`: merchants
5940 to 6049, seeded hunters 6050 to 6299, natural bots 6300 to 9999;
`Session::new` refuses them). Each population has its own range, count and
names (a removed bot's name is released), so resizing one never moves another.
Player IDs are handed out below 5940. A restart resets the connection ID
counter. If a crowd reaches 1,000 IDs in one view, the server uses individual
user-in and user-out packets in place of the region list. Region detail replies
are split before they exceed the client's signed frame length.
The reserved-name set and the random generator live in `bots.rs` too, with a
nickname generator for the hunting bots (patterns and word lists in
`data/hunt-bots.json`, ASCII, 4 to 20 characters). Short fantasy handles and
English words dominate, with Turkish words, mixed names and numbered nicknames.
Migration `061-hunt-bot-varied-names` refreshes the original name rule and
renames about 65% of the existing bot roster while preserving all name-keyed
progress, items, clan and friendship records. Custom naming rules stay intact.
Online counts, `/online`, rankings, the party
board, letters, whispers (not found), trades, parties and skill or attack
targeting never see them. Players see them enter and leave through the regular
region lists and user-in records. A bot name never matches a saved character
and character creation and renaming refuse it while the server runs.

- Stock is runtime-only. It is generated at server start and re-rolled for each
  bot every 2 to 4 hours (random per bot, so they are staggered) with a new
  merchant message. A bot that sells out restocks 10 to 20 minutes later.
- Merchant messages (chat channel 14) are not sent in a burst. Each bot has its
  own timer: the first message comes 1 to 40 minutes after start, then one every
  20 to 40 minutes (`advert_minutes`); a restock sends one and resets the timer.
  At most `ceil(bots * 30 s / shortest interval)` timed messages go out per
  30-second tick (3 for 110 bots), so the queue never grows; the rest wait for
  the next tick (restock messages are extra but rare, as restock timers are random).
  Players entering a region get the stall icons only, no message replay.
- A stall holds 4 to 12 listings, one per item, the dearest piece first (owner
  rule, by the price of one piece; natural bots' stalls too). Category weights are materials
  5, scrolls 3, normal gear 3, uniques 2, high-plus gear 1, chests 1 and fragments 1, with
  per-stall caps (6 materials, 3 normal gear, 2 uniques, 1 high-plus, 3 fragments, 2 chests).
  Pool items carry an optional `weight` (default 1) for the pick within a pool.
  Pools: eleven upgrade scrolls (Low, Middle and High Class upgrade, Blessed
  Upgrade, Elemental and Reduce, Blessed Enchant STR, HP, DEX, INT and MAGIC),
  quest materials (monster parts and other origin items of quest exchanges, stacks of
  1 to 10, boss-only parts 1 to 3), fragments 389160000 to 389166000, treasure
  chests 379154000, 379155000, 379156000, and 85 unique items (monster drops, rings,
  belts and other jewellery, extension attribute 4) with fixed price bands and weights
  taken from their stat bonuses and the level of the monster that drops them (rare
  ones sell for hundreds of millions at weight 1, common belts for a few million at weight 25).
  Owner override: the most valued jewellery is the dearest and rarest (weight 1): Ring
  of the Felankor 700 to 900 million; Rings of Life, Courage and Magic and the Iron
  Necklace 300 to 450 million; Iron Belt 250 to 400 million; Warrior Earring and
  Scorpion Shield 150 to 250 million; Lobo, Lupus and Lycaon pendants 120 to 200 million.
  Gear is Middle and High Class (item table grade 2 and 3) and always upgraded
  (+1 and up): the native tooltip prints "Item Grade" only for upgrade rows, so
  +0 gear would show no class. Gear has a required level of at least 40, tradable and
  without quest, unique, event, bound or cash flags; the NPC shop caps do not apply
  (`respect_shop_rules` is off). Items with an NPC price under `min_price`
  (10,000) are not stocked, except quest materials.
- Scroll and material prices are a random 85 to 99 percent of the NPC buy
  price, rounded to a tidy figure. A pool item with a `price` band ignores the NPC
  price (and `min_price`): a random value in the band rounded to `fixed_price_round`
  (50,000). Chests: Red 2.0 to 2.5 million, Green 3.5 to 4.5 million, Blue 5.5 to
  7 million. Boss-only quest parts: 1 to 2 million. Items whose NPC sell-back
  is the full price, and items under 100 Noah (unless fixed-band), are never stocked, so buying from
  a bot and selling to an NPC never profits (covered by a test). Fragment prices
  start near 5 million and rise by 3 to 5 million per level. No line passes the coin limit.
- Gear is priced by worth. An item's value (0 to 1) is 0.7 times its required
  level scaled from 40 to 64 plus 0.3 times its NPC price scaled over the eligible items of
  the same kind, so Full Plate < Chitin < Chitin Shell and pauldron > pads > helmet > gloves
  and boots. Normal gear +1 to +6 costs `gear_base_price` (150,000 to 1,000,000 by value) times
  `plus_multipliers` (1, 1.5, 2.2, 3.5, 6, 10), never under `min_gear_price` (100,000) nor an
  NPC sell-back, rounded to 10,000. Gear at +4 to +6 costs at least what
  the way to +7 makes them worth (owner rule, `Market::risk_price`): back from the +7 price,
  each level is the next one times its odds (25, 50 and 70 %) less 2.65 million for the try, so
  a Shard costs about 7, 13 and 32 million there and a Cleaver 1.6, 5 and 16. High-plus +7 to +10 costs a value position inside the
  plus level's band (`high_plus_price`: +7 30 to 150 million, +8 80 to 350, +9 200 to 650,
  +10 400 to 999) with a random 5 percent jitter, rounded to 1 million. The plus level is
  drawn by weight first (`normal_plus_weights` 6,5,4,3,2,1; `high_plus_weights` 12,5,2,1),
  then a random item of that level, so +10 is rare.
- Spots stand on open ground: no collision face within body height, no roof
  above, in the market's walkable region, at least 5.5 m from any NPC and 2.8 m
  from each other (a compact market). Migration `053-merchant-bot-spots` moved
  the 34 spots that stood inside or against buildings or on the far outer rows
  (only rows that still hold the old position). Bots wear real `+1` to `+8`
  variants (`bots::dress`): a set is one level, one piece may differ by one.
  A test checks every spot against the client's terrain and collision files
  (skipped without them).
- Configuration is data: `data/merchant-bots.json`, shipped by migrations
  `045-merchant-bots`, `046-merchant-bot-stock`, `047-merchant-bot-tuning` and
  `048-merchant-bot-value` (the retunes replace the settings, pool and, for 048, advert rows;
  048 adds the new spots without touching existing ones) and
  `050-merchant-bots-110` (appends the 68 added spots, keeps edited rows, moves
  the advert interval only while it still has the old value) as `world_reference_rules` rows `MERCHANT_BOT` (settings,
  spot, pool, look, names, adverts) and mirrored in the world template. Edit
  the rows in a save to tune counts, pools, prices or timing; with no rows,
  bots are off. Not verifiable without a client: the sitting pose, advert
  bubbles and icons, re-publish on restock and the face and hair models.

### Natural bots

A third population, `op bots natural <n>` (0 on a new save, at most 3,000 playing, ids 6300
to 9999 (3,700: the rest hold at most 700 bots resting at stalls), runtime table `bot_counts` kind `natural`). A natural bot is a server-only
character that lives like a new player instead of wearing invented gear: it
starts at level 1 in Moradon with only the ordinary starter kit and Noah
(`starter::Catalog::kit`, `starter::STARTER_COINS`) and has only what it earns.
It shares the movement, combat, party and support code of the seeded hunters
(one `Squad`, `hunt_natural.rs`); the differences are:

- Persistence: the runtime tables `natural_bots` (level, experience, Noah, look,
  position, session and budget state) and `natural_bot_items` (bag and worn items),
  created by migration `055-hunt-bots-natural` and by the server, never part of
  the world template. Natural bots are not rows of the player tables (those are
  keyed by account and slot across about thirty tables, ranking and online
  counts); their names are reserved like the other bots' (`bots::reserve`).
  The count is the number of natural bots that should be online and grinding, not
  the number of characters: rested accounts stay in the table (the login director
  below). Lowering it never deletes a character. Rows are written at once when a bot logs out or levels up and every
  15 s otherwise (the stopper ends the process without a flush, so at most about
  15 s of progress is lost). `op bots natural` answers with an error, and saves
  nothing, when the starter item catalog is missing. The admin tool's read-only Bots tab lists their saved progression,
  equipment, inventory, inn, quests and last recorded online state.
- Reset: `op bots natural reset` wipes every natural bot as if their accounts
  were deleted. The chat task only sets a flag on the shared config; the hunting
  loop executes it on its next tick: online bots leave at once (stall closed,
  party left, removed from the view), benched ones are forgotten, all `natural_*`
  rows and the clans the bots formed (with their ranking, mark and alliance rows;
  a clan a player joined is kept) are deleted in one transaction (nothing changes
  if it fails), and the names are released. The stored count is kept, so new
  level-1 characters are made up to it. Seeded hunters, merchants, player clans
  and player data are untouched.
- Level bands and the login director (`hunt_balance.rs`): the count is the number
  of bots online, the accounts (table rows) may outnumber it, and every manage
  tick (5 s) a director keeps the online levels in a stable shape so every level
  range has life. Ids belong to a login slot, not to an account, so only the
  online count is limited to the 3,700 ids (at most 3,000 grind; resting bots may hold only the ids the grinders leave free, see the play budget). There is no cap on the table: a natural
  bot is one `natural_bots` row (no lobby account), and a new level-1 character
  is made whenever the Moradon band is short and no rested or due account fits,
  so the shape holds however long the server runs (a bot plays only about 16 hours
  a day, so the table grows over the months).

  | Band | Levels | End-state share |
  | --- | --- | --- |
  | Moradon | 1-24 | 6 % |
  | | 25-34 | 7 % |
  | | 35-44 | 9 % |
  | | 45-49 | 8 % |
  | | 50-59 | 30 % |
  | | 60-69 | 30 % |
  | | 70-80 | 10 % |

  Moradon is the levels below the homelands' entry level 25 (seeded hunters leave
  Moradon at 22, natural bots may stay until their areas run out); the shares rise
  from the bottom to the 50-70 core like a bell and keep the 70+ bands about as
  small as the sub-50 ones. Targets are shares of the count, rounded so they add
  up (largest remainder). The shape adapts to the population: Moradon always
  keeps its share (new accounts fill it); a band above Moradon with no account at
  all donates its share, and a band never gets more than the accounts that can play today (online ones and
  benched ones with budget left; an account that rests until tomorrow does not
  count, so a band is not left short for good; the surplus moves on). Donated shares go to the two highest existing bands above
  Moradon, 60 % and 40 %, so a population whose best bot is level 40 puts the
  leftover on 35-44 and 25-34 and nothing is ever asked of a level nobody has
  (the 40s are not treated as rare as the 80s will be). With a count of 20 or
  more every band that has accounts keeps at least one bot. The shape converges
  to the table as the accounts level up; the start (everyone level 1) is skewed.
  Each tick the director, in order: stands up accounts whose stall was still open
  at a restart; makes up to two new level-1 accounts when Moradon is under its
  target and no Moradon-band account rests or is about to log in; brings back
  first, 40 a tick, the accounts that were online when the server stopped
  (so a restart refills the world within a minute); logs in up to
  three due accounts (budget left, rest over) into bands under target, chosen at
  random weighted by the shortage (when no short band has a due account, any
  band below its limit, target plus a fifth, takes the place; never above it); and,
  once the online count has reached the count, sends bots home: a band above its
  limit always sends some, a band merely above its target sends only as many as
  the short bands need, counting only accounts due to log in now (a new Moradon
  character only once its first login is due), so a steady population has no logins and logouts at all.
  A few attempts a tick, each with a 35 % chance, in a band chosen by its excess,
  taking of three random bots of that band the one whose session ends first. Only bots that are hunting, not in a party with a player,
  and not already leaving are chosen; the usual logout (`start_logout`) then
  applies (party left, town walk, selling, optional stall). A rested account keeps
  its level, items and day budget, and logs in on another day or after its rest
  (10-30 minutes, or its own next day when its budget is spent) when its band needs it.
  Bots at a stall, walking out or travelling to Moradon for a stall do not count
  as online for the bands. A stall restored after a restart starts the day's
  budget afresh like any login. `op bots natural 0` makes everyone stop (nothing
  is created or logged in) and they log out where they are, with no stall trip. The bench and
  director do a few linear passes over the accounts per 5 s tick (counts per band,
  due and about-to-log-in accounts; no per-account allocation, and a benched
  account is never rewritten just because a new day began: its budget starts at
  login). The names are one lowercase hash set (`names`, `nat_allowed`, the
  reserved set), grown as characters are made; `nickname` tries two-digit then
  four-digit suffixes after 200 and 300 plain attempts, so it still finds free
  names at 50,000 characters (tested with 60,000). Start-up reads every row with
  its items, quests and inn in point queries; the inn (192 slots) is allocated only
  for a bot that has used it, so a bench row is about a kilobyte (tens of
  thousands of rows load in seconds and tens of megabytes).
- Wolf for party players: a natural rogue in a party with players keeps its
  party Wolf up for them like a real party cast. Every living, loaded player of
  the party in the zone and in the spell's radius that does not hold it gets it
  through the favour path (transaction, `skills::save_in`, hub copy,
  `skill_refresh`); players outside the party, out of range, dead or already
  holding it are skipped. The rogue pays once: a Wolf it just cast for its bots
  is handed to the players for free, otherwise it casts one for them.
- Travel gates: a natural bot walking to a spot of the zone it stands in (from the
  town start after a respawn, a visit or the inn, or from elsewhere in the zone)
  compares the plain walk with walking to a gate, paying the fee, appearing at the
  destination of that gate group closest to the spot, and walking on over the
  terrain (`hunt_gates.rs`). Only what the player gate list offers its nation is
  used (same-zone destinations, gate and destination nation, home-nation rule),
  the fee comes out of its Noah (only when it holds four times the fee, so a
  warp never takes its potion money; otherwise it walks), and the gate is
  taken when it saves at least 50 m (owner rule: a nearer gate is used; while
  the way from its exit is still being searched the bot waits instead of
  walking off). The warp is an instant move shown like
  a respawn; it happens only at the gate (a new plan cancels the walk to it),
  and the bot's claims stay behind. Each party member decides and pays for
  itself, like players, so a poorer member may walk and catch up later. Cross-zone travel and seeded hunters are unchanged; warps and fees are
  counted in `Counters` (`gate_warps`, `gate_coins`) and the natural simulation.
  Several gates in a row are planned together (`Config::gate_chain`, up to four;
  owner rule): no gate leads from the castles to Linate or Laiba, so a bot goes
  through another village, and to Lunar Valley over three gates. The bot must
  hold four times all the fees together, each further gate must save 50 m, and
  at every exit it plans again. The walk to another zone's gate uses them too
  (the castle gate leads to the entrance of Eslant, `Brain::go_zone_gate`).
  Gates are weighed for every long same-zone walk: to a spot, back to town,
  between areas and a far follower's catch-up (`hunt_life.rs`, 120 m or more).
  The choice compares the walk to the gate plus the walk from its exit with the
  plain walk's real length, and is taken whenever no plain walk exists at all
  (any gate way then beats none). A gate object may stand on blocked ground, so
  the bot walks to the nearest walkable point within 12 m (earlier no gate walk
  ever succeeded).
- Town trips (owner rule): a natural bot goes to town the way a player does,
  with the town command (`town_return`: the bot appears at the town start, its
  claims stay behind), for every town trip (supplies, selling, gear, quests,
  shelter, logout), wherever the zone allows it (`zone_rules` `town_scroll`),
  the bot has at least half its HP and the zone has a town start for its
  nation. A bot under half HP rests until it may (owner: never a walk or a
  travel gate back to town where the command works); elsewhere (Eslant, event
  zones) it walks or takes a gate as before. Leaving the zone from the fields
  (a transfer) also takes the command first, then the way out from the town
  start. A trip to a spot of the bot's own zone takes the command first too
  when the walk out from the town start, on foot or through a gate of the town
  (`Config::gate_walk_from`), is over 20 m shorter than the plain
  walk (itself over 100 m) and than a gate's straight walk, or when the best
  gate from where it stands only lands at the town start (owner report: a bot
  walked to the Bellua gate to reach Luferson town); under half HP it rests
  first, a party member only with the party's verdict and after the party has
  healed (`Brain::town_first`). From the town start it walks out, or takes a
  town gate when shorter. A party decides once by the zone (`Squad::sync_party_command`; dead
  members do not count): where the command works every member takes it, a hurt
  one after resting; elsewhere the whole party walks or takes a gate together.
  A supply trip (no potions or arrows) of a bot outside a party may instead
  walk to a shop NPC in the fields that sells everything missing (the bot's
  nation or both; the NPC's own sell list must hold every potion and arrow
  the bot would buy), when the real path
  there and back is at most 130 % of the walk after the command: option B is
  the walk from the town start back to the spot (by the best gate it can pay
  when shorter; the command and warps count as no walk). The path search runs
  in the pool and the bot waits for it. Such a visit buys supplies only (no
  selling, gear, quests, inn or anvil). The world has few such NPCs in the
  fields: the settlements of zones 1 and 2 (per nation three potion and
  sundry NPCs about 900 to 980 m from the town start and two more about
  1,500 m away); Moradon has one just outside the 80 m town radius. Selling,
  gear and quest trips always use the command.
- Stalls: a natural bot stands as a merchant in Moradon only. One that logs out
  elsewhere and carries goods first travels to Moradon with the usual zone change
  (`natural_logout`: only when its day's budget is spent, then a transfer through its gate with
  `stall_trip` set); there it walks to town, sells, lists its goods
  (`town_visit` plans the stall without a second roll) and takes a stall spot
  as below. Without goods, in a party with a player, after a failed arrival or
  without the shop rules it logs out where it is, keeping its goods. When it begins to stand it moves to
  a random point around the round plaza in the middle of the Moradon market
  (centre and radius measured from the client collision map: the middle of its
  largest wall-free disc, `PLAZA` in `hunt_economy.rs`): uniform angle, distance
  from a triangular law (6 m to 40 m, densest near 14 m, thinning out toward the
  outer market), walkable, reachable on foot from a market point, at least 3 m
  from any non-walkable cell (never at the foot of a wall, column or fountain)
  and 3 m from every standing merchant, natural stall and player stall. When the
  dense part is full it tries anywhere in the disc at the same gap, then relaxes
  the gap to 2 m and 1 m (never the wall clearance); with no point at all it
  falls back to the old rule (a free merchant spot, else a point of the spots'
  bounding box; that last box point also keeps the wall clearance, and drops it
  only when nothing else works). Without a merchant spot list the bot stands
  where it is. A restored Moradon stall stays at its saved place only when that
  place complies (3 m wall clearance, inside the ring, reachable) and is 3 m
  from every other stall and merchant; otherwise it is placed anew, so an old
  pile resolves with one stall left in place. An
  old saved stall outside Moradon is dropped and the bot keeps its goods. The bot walks to the new place
  along its normal path, using the market stairs if needed. The search may
  span ticks with its destination reserved; the stall opens on arrival and
  the bot remains at that place without hunting movement; clients ignore a jump of a character they already
  show, so a bot moved at once was seen where it was, apart from its booth. A
  walking bot holds its destination against other stalls. Only when no path
  exists is it moved at once (user-out and user-in). The place is saved with
  the bot's row, so a restart reopens the stall in the same place.
- Fairness: a natural bot swings with its real attack and hit rate and at its
  weapon's delay (`BotStrike.power`, rolled by `World::natural_damage_roll`: hit
  roll against the monster's evasion, `attack * 200 / (defence + 240)` with the
  basic-hit spread, skills scale it; a spell instead rolls the player magic
  formula from its table damage, charisma and the monster's resistance, and a
  basic swing makes no second miss roll), and takes full monster damage against its
  real defence and HP; the seeded hunters keep the "hits to kill" model. Credit
  and loot are keyed by the bot id; a bot that logs out has its damage on living
  monsters and its pending credit removed (`World::purge_natural`), and pending
  credit is paid before logouts are processed, so a new character reusing an id
  inherits nothing and the next kill goes to whoever is still there.
- Experience: players' rules. A kill queues a `NaturalCredit` per natural bot
  with damage (`World::queue_natural_credits`, read from `Mob::natural_damage()`,
  never `damage_by` by hand); the squad converts it with
  `quest_rewards::amounts` (damage share of the total including players and
  seeded hunters, level penalty, party modifier and split by level for members
  within 50 m) and the server's experience rate. Natural bots therefore count
  like players in the shares of a monster. The king experience bonus and
  national points are not applied. Seeded hunters keep their invented gains.
- Loot: a natural bot, or a party by the damage of all its bots together (owner rule,
  `monsters::best_bots`), that beats the best player or party takes the loot
  (`World::natural_loot`, rolled by `loot::Book::roll_for_bot` with the real
  drop tables, no drop box) ahead of seeded hunters; coins follow the Noah rate.
  It wears an item it may wear when it beats the worn one (armour by defence,
  a weapon of the same kind by attack, a shield in the left hand; no two-handed
  or sealed items except a warrior's chosen two-hander and a mage's staff) and sells what it will not need within five levels at the real
  NPC price only in a town: on arriving through a gate, on a town visit and on the
  walk to log out. A bag with 24 or more used slots sends a bot hunting alone to
  the town of its zone (Moradon from Eslant) and back. Party coins are split by
  level between the members, and items go round the members within 50 m that
  have room, whoever did the damage (owner rule); a fragment goes to the one with the
  fewest (`Squad::loot_taker`). A rogue is an archer or an
  assassin by build; an archer fights as an archer only with a bow worn (it wears
  a bow it loots and may use, otherwise it fights as an assassin). Tier 2: potions
  and arrows stay virtual and free, durability and repair are not simulated, and
  nothing is bought.
- Death: the player rule (`death::amount`: 5 % of the level's experience, none
  below level 6 or in exempt zones); the level can drop.
- No abstract mode: a natural bot is always fully simulated like a player,
  whether or not anybody is in its zone. It walks real routes, fights the real
  monsters through `World` (real hits taken and dealt, real potions, real
  deaths), is paid through the normal kill queue and rolls the real drops. The
  monsters near it roam as they do near a player. There are no statistical kill
  rates, experience per hour, loot rolls or death chances for it. The tick's
  path-search budget grows with the number of simulated hunters
  (`SEARCH_PER_ACTIVE`) so a crowd that always walks is not starved.
  A long search (80,000 node allowance: walks to town, across a zone) that
  uses its whole allowance without a path is not
  repeated between the same two 20 m cells for 10 minutes (`failed_long`): a
  crowd repeating one impossible walk had used 90 % of all search nodes and
  kept every other long search waiting (`path_wait`).
  Searches over 4,000 nodes run off the tick in a worker pool (`hunt_search.rs`,
  all cores but one, at most eight, the terrain shared read-only): the first ask
  queues the search and answers `Later`, the bot asks again next tick and takes
  the finished path from a cache (keyed by zone and both ends, kept until unused
  for 10 s once the cache is full, expired once a minute). The allowance is
  3,000,000 nodes, about a whole zone grid, so a connected route is always
  found; only the ends in different walkable regions (`terrain.connected`,
  checked first) have no path, and `failed_long` remembers only a search that
  hit even that cap. Only the real long searches (80,000 nodes and more) get
  that cap; the others run in the pool with eight times their node count
  (so a close walk cannot turn into a huge detour; the cap is part of the cache
  key), and a bounded result longer than six times the straight distance plus
  300 m is dropped. A walk keeps one end point inside its area until it starts
  (`Brain::walk_end`), because a pool search is found again only by its exact
  ends. A panicking search is stored as no path; with no worker started the
  search runs on the tick. Unit tests search synchronously (`Config::set_async_search`).
  The load line reports why searches failed (disconnected, capped, short), the
  walks by purpose (to spot, wander, follow, chase, town, transfer, logout,
  pickup, gate, stall: walking now, started, average metres) and the gate
  decisions. Measured on a one-hour natural simulation: nearly all misses were
  disconnected ends or capped 80,000-node searches over a connected route
  (18 per hour); search nodes were about 11 million an hour, so path search
  was never the main load.
- Play budget (owner: 16 hours a day, the rest as an AFK merchant): each bot
  plays 15 to 17 hours a day (random per bot and day, stored), in sessions of
  3 to 6 hours with 10 to 30 minute breaks (about 3 to 4 sessions, so the day
  holds about 15 to 16 h of play with an hour of breaks inside it, and 7 to 9
  hours of rest). A
  bot's day does not start at UTC midnight: each bot has a fixed offset of
  `0..24 h` from a stable hash of its name (`day_offset`, derived, not saved;
  `play_day` is the bot's own day number), so the days start spread evenly over
  the 24 hours instead of all bots grinding and resting together. The budget
  is also a window of the bot's own day: it plays only in the first budget
  hours after its day starts, and the hours after that are its rest (and its
  stall hours). There are more accounts than online places (the director keeps
  only the wanted count playing), so a played-hours counter alone would never
  run out for a bot that is often benched and nobody would ever stand at a
  stall; the window makes every bot rest at its own time whatever it played.
  When the budget is spent or the window has less than 10 minutes left
  (`NatData::spent`) the bot rests until the start of
  its own next day plus 0 to 30 minutes. Online bots stop when less than 10
  minutes of the window are left (a session never runs past it), and a benched
  account does not log in outside its window, except to reopen a stall it
  still holds (`Squad::rested`; an account whose stored day is an older one,
  not yet rolled, or whose budget is an old short one, is judged by the
  shortest budget, 15 h). A new account is only made with a name whose day
  still has its window open, so it can play at once. Only bots that are online
  when their window closes stand at a stall; a benched one simply rests. The rest is town time, not play: the
  bot first does a town visit of 2 to 4 minutes, strolling about (`rest_visit`: selling, buying
  from other stalls and upgrade scrolls, the anvil, all through the existing
  visit, `browse_stalls` and `upgrade_at_anvils` paths), then a bot with
  sellable goods always stands as a merchant for the remaining rest (a bot
  outside Moradon walks there first, then does the visit), the stall ends at
  its next day and the bot logs in for it at once; a bot with nothing to sell
  logs out after the visit until then. A break between two sessions of the
  day is a plain logout, never a stall (stalls are the day's rest only, so
  breaks do not eat into it). A bot that goes back to hunting or shelter
  drops the rest flags (`set_plan`). With `op bots natural 0` the natural
  stalls close. Resting bots do not
  count as grinding, but hold ids: they may be at most 3,700 minus the wanted
  count and never more than 700 (`NATURAL_REST_MAX`: a client draws all of them in Moradon), and a bot beyond that logs out instead of standing (a stall that is
  over the cap closes). Rows from before per-bot days (a budget under 15 h with
  a UTC day number of today) keep the hours already played and get the longer
  budget (a bot whose own day already moved on may lose part of that one day).
  Hook (tier 2): the choice between logging out and standing as a merchant
  (`decide_natural`).
- Level cap 80 (the level table's last row). Every level of both nations up to
  70 has a lone spot of the owner's bands, 71 to 80 only party-only spots (a test
  walks every level and nation against the shipped spawns). Gear tiers end at 75
  (the last holds above). Natural-only homeland areas cover levels 49 to 66 where
  the seeded areas leave gaps (migration `055-hunt-bots-natural`).
  Migration `062-natural-spots` adds natural-only spots (areas 1050
  and up in `data/hunt-bots.json`): El Morad Skeleton Champions (level 35 to 41,
  the five prototype 1103 spawns, radius 35 m) and 196 generated ones. The
  generator took every ordinary monster with nine or more spawns in zones 1, 2, 21,
  11 and 12 (not event spawns, level 80 at most), clustered the spawns not yet in
  an area listing it (single linkage 60 m, at least four spawns), centred the area
  on the cluster (radius = reach + 15 m within 25 to 120 m, neighbours within five
  levels join, band min - 3 to max + 2) and dropped Moradon spots above level 28
  (they would pull level 30+ bots out of their homeland) and five Moradon spots
  cut off over the terrain. A generated spot never overlaps an earlier area
  that lists one of its monsters (it is shrunk until it does not, and dropped
  when under 15 m or four of its monsters remain), so no spawn is counted by
  two spots. The rows are literal data; nothing is computed at migration time.
- Places (`Squad::best_spot`, owner rule: an even spread). The owner reviewed
  every spot (migration `063-owner-spots`): 101 were removed (marked
  `"removed": true` in `data/hunt-bots.json` so area numbers keep their
  place), 83 got new level bands, and 24 party-only Eslant spots were
  appended (ids 1247 and up: Brahman, Paramun, Giant golem, Stone golem, Dark
  stone and Titan, clustered from the spawns of both Eslants; the monsters
  stand at level 80 to 130 on purpose). Migration `064-split-spots` then replaced
  each of those spots (now marked removed; new ids 1271 and up) by one spot per
  spawn group of its own monsters (321 spots; usually five monsters, 34 hold two,
  44 three, 25 four, 5 six to nine, 12 ten or more where spawn boxes overlap;
  adjacent small groups merged so that no monster belongs to two spots; band,
  nation and `min_party` kept; the seeded hunters shared out, at most one per
  monster, the rest moved to spots of the same zone and a near band; a spot left
  without one is natural-only) and dropped spots standing beside aggressive
  monsters of their level (rare bosses ignored) while a safe spot of the same parent
  remained; a spot the owner edited is left alone. Migration `066-party-spots`
  (ids in `data/hunt-bots-066.json`) removed the 34 spots that hold two monsters at
  most (counted as a test counts them: the spot's own spawn rows with the box
  centre inside the radius, respawn at most 120 s; their seeded hunters went to
  spots of the same zone and nation with room, never more hunters than monsters,
  per-nation totals unchanged) and gave every spot whose band starts at level 40
  or later `min_party` 4 (six-member spots stay six; 118 rows). Migration
  `067-death-knight-spots` added three natural-only spots for the Luferson Death
  Knight groups that had none (1154/1138, 1186/1215, 1234/1146; band and
  `min_party` of Luferson Death Knight Hall) after quest bots crowded the one
  Death Knight spot. The spot list is curated by the owner (see AGENTS.md):
  each spot, its level band and its party size are chosen by hand, and spawn
  groups without a spot are mostly left out on purpose (not fit for grinding). `min_party` binds
  the natural bots only (`pick_area`): seeded hunters rotate, transfer and log in
  to any spot. A check of all 321 spots
  against the live world found every spot's own spawns inside its radius (none
  was misplaced; spawn boxes are decimetres and a respawn lands anywhere in the
  box, so only the box says where a monster can be). Saved spots are by name, so a
  bot whose spot is gone chooses a new one. A spot is **suitable** for a group when it
  is natural-open for its nation in a zone it may enter, the group's level (a
  solo bot's, a party's average) lies inside the area's band, the group is
  at least `min_party` strong (an optional area field, default 1; 6 for every
  new Eslant spot and for the Uruk Blade, Uruk Tron, Deruvish, Apostle and
  Harpy spots of both homelands; no upper limit), the area has room
  (`natural_per_area`), it is not closed by two deaths and it is reachable.
  The group picks one suitable spot at random, each with the same chance,
  whatever its gear, the monsters' strength or pay. Crowding only filters
  (`spot_fits`, owner rule): an empty spot takes any one group, a party of
  eight on five monsters included (the spots are made for that, and a hard
  spot may need only three), and another group joins only while the spot has
  three monsters for every group (a second group from six monsters). A spot's
  monster count is its spawn slots (`World::spawn_view`, dead ones waiting to
  respawn included, owner rule), never the monsters alive at the last read. When
  every spot is taken the ones with the fewest groups are chosen; for a solo
  bot the share of three monsters per bot also applies. A group
  with a quest for monsters of a suitable spot chooses among those spots
  that have room (a quest never overrides the bands, and an XP or Noah quest
  never overrides the capacity rule: a full spot is skipped for it; owner rule:
  only a **quest party**, a group in which every member (a solo bot: itself)
  has a gear-upgrade quest, `NatData::gear_quests`, for a monster of the spot,
  may take it when it is full, however many are there. One questing member does
  not take a whole party onto a full spot: the bots with the quest form their
  own parties (below), the others form theirs and move on. A quest party keeps
  to its quest spot until the quest is handed in: capacity is not checked
  again while every member still needs a monster there, and once a member no
  longer does the normal rules apply at the next area change; quests for
  monsters outside the bands are given up as unhuntable). With
  no suitable spot the group falls back (`fallback_spot`) to the band closest
  below its level (else above), ignoring the crowd and never a spot a smaller
  group may not choose; a party with no suitable spot splits. All monsters of a
  chosen area are fair targets whatever their level (the earlier +2/+10 and
  danger windows are gone; before the world is read the plain window applies).
  Lone bots have no suitable spot from level 71 (both nations) and rely on the
  fallback or a big party. A zone is left only when no spot of the bot's group
  suits there (first Eslant, homeland, Moradon with a suitable spot); a lone bot
  left in a party-only spot (its party ended) need not wait out the 45
  minutes. A party of six or more may choose spots of another zone: its members
  walk through the exit separately (`regroup_to`) and gather again on arrival
  (`gather_regroups`). Login still falls back to the closest area
  (`Config::closest_area`), and when none exists the bot retries in 10 minutes.
  **Quest spots** (`quests::quest_areas`, owner rule: nobody has to define them)
  are made at start from the spawns: up to four per monster and nation for every
  monster a gear quest wants where no `HUNT_BOT` spot covers its spawns at the
  quest's level (`Area::quest`, natural-only, party of four, centre on the
  densest spawns). A party with the quest goes there first, and
  it returns to an ordinary spot once no member needs the monster
  (`Brain::quest_stay`). In the homelands every other party chooses among those of its
  level as among the ordinary spots (owner rule: every spot is open to every party); in
  Eslant only the ones in `ESLANT_OPEN`, the rest only when no
  ordinary spot has room (`Candidate::overflow`). Lone bots, seeded hunters and
  the fallback never use them. Burning Skeletons spawn over some 100 by 100
  metres, so their spots cover the whole field (migration 073), in Karus also
  the field beside the Death Knights; they are quest spots too
  (`"quest":true` in the rule).
  A zone change walks to the exit of the zone's route (where no gate is mapped,
  as in Eslant, the arrival point). 6 % of area changes of homeland bots from
  level 25 are a visit to Moradon (1 to 2 minutes) and back. Natural-only areas
  have `"natural":true` and no seeded quota (`Area::open`).
- Parties of natural bots (`form_natural_parties`): natural bots always look for
  a party, outside the `party_percent` share that limits the seeded hunters. In one
  pass per manage tick every solo bot that is hunting (not in town, at a stall,
  away, on a quest or supply trip, in a regroup or in the cooldown after leaving a
  party) first joins a natural party with room of its zone and nation (leader
  within `party_level_spread`, wherever it hunts; parties with a player are never
  touched), then the rest of each zone and nation gather by level (clanmates and a
  priest first). Owner rule, quest parties: bots with a gear-upgrade
  quest (`gear_quests` and a monster still needed) party with bots who share a
  quest monster, the others with bots who have none (`quest_kin`): a joiner
  prefers a party of its kind and never joins a party whose members all have
  the quest unless it shares it, small parties of the same kind merge first,
  parties of different kinds merge only after the solos have joined their
  kin, and never into a party that already has its spot's size or that grew
  by a same-kind merge; a gathering takes the other kind only to reach its
  minimum size. Owner rule, gathering (`gather_quest_parties`, once a minute):
  for each party-only spot the bots of its zone, nation and band that need its
  monster for a gear-upgrade quest leave their mixed parties and form one of
  the spot's `min_party` to eight members (one new party per spot and pass, at
  most one per four monsters of the spot at a time). Only a party whose every member
  needs the monster, or that hunts at such a spot now, counts as already together:
  the needing members of a mixed party that hunts elsewhere are called. With too few of them nobody
  moves; bots in a fight, resting, on a trip or in a party with a player are left
  alone, a spot claimed by a player gathers
  nobody, a bot is called at most every 20 minutes, and a party prefers the spot
  every member has a gear quest at. Only a gear-upgrade quest of every member
  (a solo bot: its own) also opens a spot whose band ended up to 20 levels below
  the group (`GEAR_QUEST_OVER`): several gear quests want monsters whose spots
  end below the quest's own level. A bot without the quest can stay solo when the only open
  parties are pure quest parties (and a quest bot with no kin joins a mixed
  party instead of staying solo). A bot whose level is inside a band with party-only spots (4 from
  level 40, 6 at the top) aims at `Config::party_need` (4 or 6) to 8 members
  (`BIG_PARTY`) and its party grows to 8 by joiners; reaching that need
  makes the leader choose a spot at once. A level-40 to 55 bot still has spots
  with a lower band minimum it may hunt alone; from 56 on a bot that finds no
  party falls back to the closest band below that its size may choose
  (`fallback_spot`, never `min_party` above its size) and keeps looking for a
  party in the next pass. The others use `party_size` (2 to 5)
  and priests keep `seat_lone_priests`. A bot stays solo only when nobody fits.
- Priest cap (owner rule): a natural party takes one priest up to six members and
  two at seven or eight (`priest_cap`); the rest are attackers, so the 7th or
  8th seat is a priest only when no attacker is found. Joins, new parties and
  `top_up_parties` respect it; two small parties with a priest each still merge
  (so they grow to their spot's size) and the next pass sheds the extra priest.
  Attackers fill first, and priests alone never
  form a party (they stay solo and fight alone). A natural party without a player
  that holds too many (`shed_extra_priests`, start of `form_natural_parties`) loses
  the priests that joined last, each with the party cooldown, until it is within the
  cap for its smaller size (a party of seven at a six-member spot that loses a
  member can so drop to five and must move). A leader leaving hands the lead to a
  member in the field, a fighter first. Parties with a player are never touched.
- Class mix: the owner target for natural bots is warrior 25 %, rogue 33 %,
  mage 23 %, priest 19 % (`JOB_TARGET`). A new character takes the job whose
  share of all natural bots (logged in or resting) is furthest below it
  (`jobs_by_shortfall`, a nation that has no look or kit for that job gives way
  to the next) and the race is weighted among that job's `look` rows of its
  nation. The look weights of `data/hunt-bots.json` give the same split per
  nation (migration `065-natural-classes`, only rows still equal to the shipped
  ones); seeded hunters share the rows and so follow the weights too when a
  fresh roster is made (existing ones keep their identity). The same migration
  deletes the natural bots below level 20 (all `natural_*` rows, their pairs and
  friend entries; a clan loses the member as `hunt_clans` does).
- Capacity: natural bots are counted apart from the seeded hunters and hold up
  to `natural_per_area` (default 40) per area, so a large `op bots natural` count
  spreads over all suited areas; the seeded limit (10) is unchanged.
- Dying: the second death in a spot (`SpotRec`: deaths, and the total experience
  before the first of them) closes it to that bot until its total experience is
  back to that value; a death that costs nothing (below level 6) counts too and
  reopens after a fifth of the level's experience (at least 50) is earned. The
  records are saved with the character (`natural_bots.spots`) and survive logout
  and restart. A party avoids spots any member is closed to; when no spot suits
  everyone, the members closed from the leader's best spot leave the party, or all
  of them when no one is closed (nowhere is safe for the group). A bot alone with
  no safe spot goes to the easiest one (the kind it loses the least health to).
  Mages and priests leave out spells with no direct damage.
- Saving: natural rows are written on the 15 s cadence and at logout or level-up;
  seeded rows keep the slow `save_seconds` cadence. A bot's item rows are only
  rewritten when its bag or worn items changed (`NatData::items_dirty`).
  Of these only the rows that differ from the saved ones are written (`natural::Rows`):
  players wait for the database meanwhile (about 60 ms for 3,500 bots, 375 ms before).
  `open_db` uses `synchronous=NORMAL`: a stopped server loses nothing, a power cut at
  most the last moments. `Start-ServerWatch.ps1` runs the server above normal priority.
- Economy (`hunt_economy.rs`, tables `natural_bot_inn` and the `stall_*` columns of
  `natural_bots`, migration `056-natural-economy`; natural bots only, the seeded
  hunters keep their free supply). Everything a bot does with items happens in a
  town visit (arrival, or the walk to log out), in this order: wearable inn items
  come out, an NPC buys what it does not need (or the item is kept, see net
  worth), potions and arrows are bought, a better wearable piece the shops sell
  is bought and worn, and at a town anvil the worn gear is upgraded.
  Owner rule: loot a bot takes is binned at once (no slot, no Noah) when it
  is not countable (the bag's stacking test) and is worth less than a level
  limit (1,000 below level 25, 5,000 from 25, 10,000 from 60) to an NPC and,
  with a market, as a merchant market line (pool products such as uniques, materials, chests,
  and the normal and high-plus gear the market lists; a price
  derived from the NPC buy price is no market signal), unless the bot wears it
  or could wear it within five levels, a quest keeps it, it is a supply or it
  has no catalog row (`NatData::is_litter`, `trash_below`); this only slows the
  bag filling, so fewer town trips.
  Prices are the real NPC unit prices (item price times the extension factor;
  the sell-back value of `shops::sell_value`). What a town sells is built from
  the selling groups of that zone's loaded merchant NPCs (as `shops::trade`
  checks them, with the shop rules); the live zone tariff applies as for a
  player and the surcharge is credited to the treasury (`Economy::refresh`,
  every 30 s). Not simulated: durability loss and repair.
  - Supplies: potions (items 389xxx) and arrows (391xxx) are real bag items. A
    drink uses one (`Brain::drink`), an archer's shot uses its arrows (a skill
    its listed number), and no potion means no drink, no arrow no shot. A
    visit buys up to 15 HP potions, 10 MP potions (warriors and
    priests and archers more, see below) and 3,000
    arrows (archers, a volley takes three or five; 9,000 for one whose Noah is ten
    times their price, `arrow_target`), spending at most 35 % of its Noah. The grade is the
    cost-effective one (`support::wanted_rung`): the cheapest per point among
    the potions that restore at least 18 % of the pool, never above the third
    grade (Water of Grace, Potion of Sagacity), a priest takes Sagacity for
    mana from level 35. A warrior takes Sagacity too once its pool has room for one
    when it drinks (about 740 MP, else the usual grade, never a dearer one) and stocks up
    to 100 mana potions for at most 15 % of its Noah a visit; running out of them alone
    sends it to no town. A priest, whose empty bag would take its party to town, stocks up
    to 100 mana (20 %) and 50 health potions (12 %), mana first. None of them wants fewer
    than the usual kit (rogues stock mana like a warrior and mages like a priest, of their usual grade), and the upgrade reserve counts only that kit (`large_stock`). Typical pools (HP warrior about 1,000 at level 30-40 and
    1,300 at 45; mage MP 1,600-2,200) give Life below ~500 HP, Love to ~1,000,
    Grace above; MP Spirit/Intelligence/Sagacity by pool. A grade whose small
    kit (a third of the target) does not fit the supply share is skipped for a
    cheaper one. Pressure steps one grade up (to Water of Favors, Potion of
    Wisdom; never further): four drinks back to back at the potion cooldown
    that each leave it under half its pool, or a death within 30 s of a drink
    (one drink counts for one death); 20 minutes without
    pressure step it down again (`PotionTier`, runtime only, lost on restart).
    A drink uses the wanted grade or the best carried one below it, a dearer
    one only when nothing cheaper is left. A bot out of potions (or of
    arrows) with 300 Noah or more goes to a town (keeping its party, see "Trips keep the party")
    (`decide_natural`, at most one trip every 20 minutes); an archer without
    arrows fights as an assassin until it has bought more (also when it cannot
    afford them) and judges spots by 60 % of the usual danger limit
    until it has restocked; it uses real potions and arrows in its fights.
  - Gear: a visit spends at most 60 % of its Noah on wearable upgrades of the
    shops, for every slot that has one: the weapon's share counts twice, an
    empty slot is filled before a worn piece is replaced, within a slot the
    dearest affordable piece wins, and each piece is worn before the next
    round. A trip happens only when that same pick would buy something
    (`gear_wanted` is a dry run of `shop_gear`). Moradon's merchants sell
    gear too (the shop list is built from the item ids the merchants' groups
    match, not the base ids); the homelands' shops need level 25. Gear is
    bought only in Moradon (owner rule): the castle towns' weapon and armour
    shops (groups ending 000) sell the +0 pieces that cannot be upgraded, so
    their gear is never offered to a bot; potions and sundries still come from
    any town. A bot that could buy something at a
    town it may enter (`Brain::gear_due`, looked at on refit every 15 minutes)
    goes there alone, shops and returns (within 80 m of its own zone's town start, the
    market included, it shops where it stands; out in the fields it walks to town
    first; when no walk can be routed it uses the town command, as a stuck
    player would, and has its visit at the town start, so no plan stalls and
    nothing is sold in the field; a zone change keeps its health and mana; the check also runs every 15 minutes, not only at a refit). A piece an upgrade replaced is
    stored in the inn when worth 5,000 or more (16 slots stay free) instead of
    being sold.
    The scroll a unique needs for +1 (`Book::unlocks`) is taken out of the inn or
    bought from a stall, and never sold while the unique waits for it. A unique with
    plus levels is priced at least like the +0 one (`Market::link_uniques`).
    Owner rule: a worn weapon or piece of armour goes to +3 at once while the
    steps cannot fail (`SAFE_PLUS`): the weapon first, plus levels before elements
    and stats, within the 45 % cap. Scrolls kept at the inn count as its own
    (`owns_scroll`). A bot uses only scrolls of the item's own class, Low, Middle
    or High (`own_class_scroll`; uniques take the High Class ones). Putting on another
    weapon or piece of armour outside the anvil ends the back-off and makes the
    gear check due (`fit`).
    Owner rule: a piece it does not wear is upgraded only when the whole road can be
    paid within the visit's budget, to a piece it would wear or to +4 (`leads_on`,
    `ROAD_PLUS`): no lone +2. The spare it works on is risked until it takes the worn
    piece's place (`takes_over`; armour is changed for 3 % more, `ARMOUR_PERCENT`), so
    Shell and Complete armour goes on to the +4 or +5 that beats a Chitin +5 (both
    counted with their sure stat scroll, `spare_score`). The cheap
    scroll is not used under a 50 % chance while a better one does the same step.
    Owner rule: a tradable unique is never sold to an NPC (`stall_unique`); one a
    bot does not wear waits in the inn and is listed first on its stall. The
    price of a unique weapon or shield (merchant bots too, `Market::unique_price`)
    follows its attack or defence next to the best unique of its kind and its bonuses:
    from 5 million at +0, one blessed try (2.65 million) more per step up to +4,
    then what making it costs with the tries lost, so +7 and up are dearer than
    any usual gear of that plus. A reverse item costs what its plus counterpart does
    (+7, +8, +9 and +10 become reverse +1, +5, +11 and +21; the levels between rise
    evenly, `Market::reverse_price`). An accessory made by compounding costs three
    times the level before, as it takes three of them. Weapons named after their owner ("Dagger of ...") are no uniques.
    Upgrades follow the player's anvil rules and have no bot-only limit on
    rate or plus level: the shared rule functions of `upgrading` (class and
    accessory/rebirth/reverse checks, recipe selection by the anvil object, the
    `succeeds` roll, the recipe's Noah, the new item's durability, one item and
    no flag) serve both the anvil request and `Book::plan`, and a test compares
    a player's result and Noah with a bot's on the same roll. Each attempt
    that can burn the item is weighed (`NatData::worth_the_risk`): the exact
    chance of the roll (`upgrading::success_chance`, a little above
    rate/10000) times the upgraded item's market value must cover the item's
    value plus the attempt's cost, unless that loss is at most 10 % of the
    bot's Noah (`UPGRADE_GAMBLE_PERCENT`, a rich bot tries either way); a
    certain attempt only needs to make the item stronger. Owner rule: a
    worn piece is risked only a little, so that nobody ends up with neither gear nor
    Noah: never a unique, with a chance of at least 60 %, below +7, and only while the
    piece and the attempt are worth at most 12 % of the bot's Noah
    (`WORN_STAKE_PERCENT`). Otherwise only a certain attempt (rate 10000: the
    elemental and stat-bonus alterations, low plus steps) is made on worn
    gear; an attempt that can burn the item is made only on a spare copy in
    the bag or inn (`NatData::spares`: a piece it may wear now or within
    five levels), and only when the result beats the weakest worn piece of
    the slots it fits (`Target`, `next_upgrade`). A spare that becomes better
    than the worn piece is not risked any further and is put on at the next refit;
    the old one becomes the spare. +8, +9 and +10 are only tried with an item worth
    at most half of the bot's Noah (`HIGH_PLUS_PERCENT`) at the market's list price
    (`Market::high_plus_value`: a variant counts as the plain item of its plus, +7
    from 30 million up). Bots also upgrade to sell (owner rule, `pays_to_sell`): any
    weapon or armour in the bag or inn that the market lists, wearable or not, when the
    chance times the price of the next plus covers the present price and the cost. That
    happens on visits to the anvil town, never as the reason for a trip (`Anvil::stock`). Now and then a bot also tries +8 with a dearer spare it would wear:
    one bot in five per item (`DARE_ONE_IN`), at odds of 30 % or more. A weapon
    or armour variant (element or stat bonus) costs what the plain piece of its plus
    costs (`Market::variant_value`). Bots put only elements on weapons, never stats
    (`stat_bonus_on_weapon`). The best quest piece of each kind that no anvil can
    upgrade is not sold when a better one replaces it: it waits in the inn and is
    worn again if the better one is lost (`NatData::keeps_backup`).
    A plain piece of armour that would beat the worn one with a safe bonus scroll the bot can pay is kept, or bought, for the anvil
    (`Economy::alterations`, `NatData::better_altered`). Owner rule: looted
    What only an NPC takes (these pieces, white gear) is sold out of the bag and
    the inn at every town visit (`sell_npc_goods_of_inn`).
    So is, by owner rule (`Economy::npc_gear`), any weapon, armour or accessory with a market
    price under 150,000 (`CHEAP_GEAR`) and every magic, rare or craft item (extension kinds
    1 to 3, which take no plus) without defence against a weapon kind or HP or MP recovery,
    which keeps room in inns and stalls. Uniques, what the bot wears, will wear or keeps as a
    quest backup, and the two best copies of each kind it could upgrade past its worn piece
    (`NatData::keeps_spare`) are not touched. Upgraded gear of +7 and higher, low class
    too, is never for the NPC but for a stall, whatever its price. A bot with less than
    500,000 Noah (`POOR_NOAH`) also keeps its three dearest low class pieces of 20,000 or
    more for its stall (`NatData::sells_cheap`), so low level players still find some.
    Gear no market list has (all low class, some middle class) has one NPC price from +3
    up; on a stall +4 to +10 cost 1.25, 1.6, 2.25, 4, 8, 16 and 32 times that
    (`UNLISTED_PLUS`): dearer with the risk, but gently (owner rule).
    Armour is compared with what a stat scroll that cannot fail still adds to it
    (`NatData::wear_score`), so a plain Chitin +5 is worn over craft Full Plate at once and
    gets its scroll on the body, instead of going to the stall. The best spare of a slot
    that is within 80 % of the worn piece (armour 60 %) and better at +7 (`NatData::works_on`) is not sold
    either: the anvil first gives it the sure element or stat, then the plus levels, one by
    one even while it is still weaker than the worn piece, as long as it is worth at most half the
    bot's Noah (`HIGH_PLUS_PERCENT`) or the try pays on average. Magic, rare and craft items and
    pieces without a recipe are no such spares. A spare +0 unique that is weaker than the worn
    piece but beats it at +3 (an Erenion beside a Wood Staff +8), where no step can fail, is
    opened with its Elemental Scroll and raised too (`NatData::opens_unique`), not sold.
    A magic weapon with an element and a market price of 500,000 or more (`DEAR_MAGIC`) goes
    on a stall instead of to the NPC.
    "... of Destruction" and "Talia skin" pieces cannot be upgraded, so a bot counts
    40 % of their defence, wears upgradeable armour instead and sells them to an
    NPC, never on a stall (`builds::dead_end_armour`); white +0 weapons and armour,
    which no anvil takes, go to the NPC too (`white_gear`). In a one-hour
    simulation on a save copy this halved the attempts (640 to 308); before
    it about 37 % of the live attempts burned the item. A bot upgrades
    only where a player could: a town with a type 8 anvil object and an anvil
    NPC (`Economy::anvils`; in the supplied data that is Moradon only), and it
    must stand within the player's range of the object (`upgrading::anvil_in_range`):
    one that does not walks there with its normal pathing to a walkable,
    connected point beside the anvil (`Squad::reach_anvil`, never a jump) and
    upgrades on arrival (`Brain::anvil_walk`); with no path it upgrades only if
    already in range. Moradon's raised market is reached in either direction
    over the stair's original collision-mesh waypoints; after upgrading, the
    bot returns through the town start and its trusted exit toward its hunting
    area. Each result sends the native region-wide anvil object event to
    nearby players, independent of the upgrading bot's visibility.
    Normal +7 to +8 attempts and every rebirth level upgrade also produce
    a global English chat notice after the result is saved. Both success and
    failure name the bot, the target item's English name and intended plus
    level, with the `(Rebirth)` suffix for rebirth items. Other normal upgrades
    do not produce global notices.
    A unique item a player or a bot gets from a monster, a treasure chest or a
    fragment is announced the same way (`unique_notice.rs`, owner rule; a bot's
    after its items are saved): `<name> has obtained the unique item <item>!`.
    Trades, stalls, quest rewards and the inn announce nothing.
    A bot already in town between hunts (within the town
    shop radius of the route start) is accepted as due too. A flag dropped
    because the bot is ineligible, or a walk cut short, sets the back-off. A bot of the
    homelands makes a town trip to Moradon (as for gear, only into a zone it
    may enter) when `NatData::anvil_trip` finds an upgrade it can pay *after*
    the arrival's restock (the potions and arrows it lacks, within their share
    of its Noah); a visit or trip that upgraded nothing backs the bot off
    `ANVIL_BACKOFF_CHECKS` gear checks, so near the cap it cannot travel in a
    loop. A bot from Eslant, whose spots take parties only, goes on from such a trip to
    its homeland (`natural_arrival`), and one no zone has a spot for alone belongs there
    too (`natural_zone`), never among Moradon's beginners. The visit only marks the bot (`Brain::anvil_due`, set when
    `upgrade_wanted` holds); `Squad::upgrade_at_anvils` (every tick) runs
    `NatData::upgrade_gear` with no lock held (the stall snapshot takes the hub
    lock briefly; only a purchase takes the database lock and then the hub
    lock): for each worn item it keeps using (not outgrown within five levels)
    it takes the likeliest single-scroll recipe that gives a stronger item,
    pays the anvil's Noah, rolls, and on a failure the item is destroyed as for
    a player; after a success it goes on up the plus levels. All attempts of one
    visit (scrolls and anvil Noah together) stay within 45 % of the Noah it had
    when the upgrading began or what is above the reserve, whichever is less
    (`upgrade_budget`; the reserve, `NatData::upgrade_reserve`, is the price
    of a full kit of potions, and arrows for an archer, at the town's shop).
    The scroll is one it carries (not sealed), else the cheaper of the
    cheapest stall of its zone that lists it (bought as in `browse_stalls`,
    one unit, `merchant::bot_buy`, which now also buys one unit of a stack) and
    the NPC shop of the town (price with the tariff; it needs a free bag slot,
    as a player's purchase does). Bot-only rules left are policy: the 45 % cap
    per visit, the reserve, keeping to worn items it keeps using, a stronger
    result, one scroll without the bonus item, and the back-off. Every attempt
    logs an INFO line (target `reko_server::hunt_bot`, "natural bot upgrade
    attempt": bot, before, after or `burned`, scroll, cost, source `carried`,
    `shop` or `stall:<seller>`, zone).
  - Net worth: Noah plus the market value (the price a merchant bot would ask,
    `Market::price_item`, else the NPC price) of the bag, worn items and inn. A
    spare tradable item is worth trading when its market value is at least 20,000
    Noah and at least 1 % of the net worth (`TRADE_*` constants): it is kept
    (stored in the inn) instead of sold to an NPC, so a bot with 100 million
    ignores a 100,000 item and a poor one keeps it for a stall. Prices do not
    change, only that choice. Supplies and items it will wear within five levels
    are never sold.
  - Stackables (scrolls and the like, not potions and arrows): bots never
    buy them from stalls and players rarely do, so a town visit sells the excess
    to an NPC at the NPC price (inn
    first, then the bag). Bag and inn are counted together; a bot keeps its
    quest needs plus `STACK_KEEP` (10) more, or the scrolls its planned anvil
    attempts need (`NatData::upgrade_scrolls`, up to 9 per worn item within its
    upgrade budget) if that is more. What is left is kept only when it is
    stall-worthy (`stall_worthy`: a stall pays more than an NPC and ten units
    are worth at least 20,000, as upgrade scrolls are) or the planned upgrade
    uses it; cheap stacks go to the NPC whole, as before. Stackables are never
    rebought from stalls (`wants`).
  - Inn: a bot's own inn of 192 slots (`natural_bot_inn`; no fee, as the real
    inn charges none for items), shared stacks as in the real one. Valuable
    spares go in; wearable ones come out at the next visit; a stall takes up to
    twelve of the dearest out. A full inn leaves the item in the bag.
    Stall-worthy stacks wait in the inn too (stalls stand only at the day's
    rest). Items of the potion family (389) off the bot's HP and MP ladders
    are sold to the NPC from bag and inn at every town visit
    (`tidy_supplies`): dropped potion kinds, resistance potions, holy water
    and the gems that share the family (Crystal, Opal, Crude Sapphire), which
    `is_supply` otherwise keeps out of every sale; quest items stay.
    A solo bot's full-bag trip runs at most every 10 minutes (`bag_check`),
    so a bag a visit cannot empty never keeps it in town (owner report: bots
    stood at the Luferson town start for minutes, visiting again and again).
  - Offline merchant: when a bot's day's play time is spent and it has
    something worth listing, it stands at a stall in Moradon until its next day
    (see Play budget; `Plan::Stall`, row columns `stall_until` and
    `stall_prices`, as `slot:item:price`, the item id is checked when the stall
    opens) instead of logging out; the stall time is not play time and
    the bot is not simulated while it stands. Listings come only from its bag
    and inn, at the merchant bots' price rules (`Market::price_item`, never at
    or under what an NPC pays), at most 12, in the hub like any stall
    (`merchant::open_natural`). A player buys exactly as from another
    merchant: `merchant::buy` settles a natural seller's rows as deltas (item
    count down, Noah up, cap and listed item checked) in the same transaction
    (`settle_natural_seller`), and queues a sale by the seller's name
    (`Hub::nat_sales`, `NatSale`) that the squad applies as the same delta to
    the standing bot or, if it logged out meanwhile, to its bench entry; never to
    another bot that took the slot. The bot's row is flushed before the stall
    opens (the tick after it begins standing). A sold-out or empty stall ends the
    stand. The stall survives a restart: the bot stands again until its time
    ends, in the town (zone) it stood in.
  - Bot-to-bot trade (`Squad::browse_stalls`, every 5 s, one purchase per
    bot per 60 to 180 s while it stands in town): a natural bot looks at every
    published stall in its zone (players' and natural bots'; the seeded merchants'
    only for upgrades, because their prices follow the same rules so nothing there
    is under market) and buys single items (and the upgrade scrolls of `upgrade_gear`) that are a wearable upgrade for at
    most 50 % of its Noah, or underpriced resale goods (market value at least
    150 % of the price, price at most 20 % of its Noah, worth trading) it
    will list later. Candidates are chosen from a snapshot with no lock held;
    only the purchase takes db then hub. `merchant::bot_buy` moves items and Noah
    of both sides in one transaction that also writes the buyer's whole state. Distance to the stall is not checked (same zone).
  - Startup: `natural::load` fails loudly (the squad does not start) when the
    natural tables lack migration 056; apply it with the server stopped.
  - Admin tool: bots are not accounts; the admin tool does not edit these
    tables (they are readable), so `ops.rs` is unchanged.
- Treasure chests and fragments (`hunt_prizes.rs`, owner rule): a bot never bins the
  Red, Green and Blue Treasure Chests and the seven fragments or sells them to an NPC.
  They wait in its inn and are opened on a town visit in Moradon,
  where `[Operator] Moira` and the Chaotic Generator stand, with the player's
  draws (`chests::CHESTS` rows, `chaotic::pool`); like the shops, the NPC is not
  walked to. Two bag slots stay free; after each bagful the bot wears what is
  better and keeps or sells the rest, up to ten bagfuls a visit. A chest or ten
  fragments are a reason for a trip to Moradon (`NatData::prizes_wait`). A castle
  quest that pays a chest (874 and 875, 30 Grell) counts as a gear quest, so
  parties gather for it. Fragments drop only in Bifrost (see the daily outing
  there below). Log line: `natural bot opened a chest or fragment`. Bots trade the
  Red chest, the pay of the Border Defence War, and the fragments (`is_traded`): one with less
  than 2,000,000 Noah lists them on its stall (`NatData::sells_prize`), one with more opens
  its own, and a bot buys them from a bot's or player's stall and opens them at once, a Red
  chest for at most 25% of its Noah, a fragment for at most 10%, one after the other
  (`buys_chest`). A fragment costs 80% of what comes out of it on average at the market's
  prices (`Prizes::fragment_prices`: 1 to 6.6 million). Unique accessories the market does not
  list, such as the four rings out of the fragments, are priced by their bonuses, from
  5 million (`merchant_bot::accessory_price`). For the four rings and
  thirteen other accessories the owner set the price at +0 (`merchant_bot::ACCESSORY_SET`). A bot wears the best accessories for its class
  (`GearPref::item_score`).
- Quests (`hunt_quests.rs`, table `natural_bot_quests`, migration
  `057-natural-quests`; natural bots only). A natural bot takes the quests a
  player of its class, nation and level would, from the same tables the NPC
  scripts use (the quest helper rows give level, minimum experience, class,
  nation, town; the kill table and the item exchange give the objectives,
  Noah cost and rewards). State is the player's: 1 accepted, 2 completed
  (one-time), 4 abandoned or re-offered (the repeatable ingredient quests of
  `npc_scripts::REPEATABLE_QUESTS` end in 4), kept per bot name with its four
  kill counters; a one-time quest is never taken twice.
  - Covered: plain NPC quests with a monster kill count (338 of the 793
    class/nation quest entries of the tables) or items that monsters drop
    directly (90), whose NPC is in Luferson, El Morad or Moradon, and those of
    the NPC at the entrance of Eslant (below). Left out
    (counted at load, `Book::skipped`): 219 without an ordinary accept and
    turn-in flow, 31 with a special NPC or quest (job change, suppression
    entry, quest items handed out on acceptance, letter chains, chocolate), 85
    that ask for an item no monster drops, those whose NPC is in another zone
    (Colony, Ardream, Lunar), 1 whose reward the client lacks. No dialogue choices are made except
    picking a reward of a choice exchange; player-kill and skill/job markers
    are not covered. Experience-point and national-point rewards: experience
    is paid, national points are not tracked for bots. Distance to the NPC
    is not checked (the town of the zone is the NPC). A quest whose NPC is
    not spawned in its town (spawns or merchants) is left out too. The quest
    book is read once per start (an edit of the tables needs a restart).
  - Taking and handing in happen in a town visit (`quests::visit`, before the
    inn, selling and shopping): quests that are not worth carrying on are given up (also every 20 s
    away from town, `NatData::stale_quests`): unstarted ones it has outgrown
    (more than four levels above) or no safe spot holds the monsters of,
    started ones once it is more than eight levels above or the monsters are
    out of reach; a gear quest (a Luferson or El Morad castle quest whose
    reward, or one of its choices, is an item the bot would wear:
    `NatData::gear_quest`; Moradon's pay randomized gear and do not count) is
    (as it is, or armour with a bonus scroll it can pay)
    taken before any other, in place of a quest the bot carries but never began
    when its slots are full (`NatData::make_room`), and kept at any level difference (owner rule; still given up when no spot it can hunt holds its monsters), noted at each visit
    (`note_gear_quests`; until the first visit after a start every quest
    paying gear counts); finished ones in this
    town are handed in, then new eligible ones are taken, at most three at
    once (eight with gear quests, which include the rings, earrings, pendants and
    belts only quests pay, items 910100000 up), best first (a quest is only taken when some spot of its zones holds a
    monster it wants that is safe for the bot, `Brain::huntable`, which also
    counts the party-only spots whose band holds its level, so a bot takes and
    keeps their quests while it is alone and looks for companions; in a party, and
    also for a priest looking for a party, any monster counts, see
    `Brain::quest_huntable`; and when the
    bot has two or more levels left before it outgrows it): the Noah and the gear it would wear that the rewards
    are worth (gear by what a shop charges, at least 1,000), a tenth of the
    experience, then the level closest to its own. A quest needs an area its
    nation may hunt in that holds one of its monsters (kill targets, or
    droppers of the items). A bot whose bag has no room for the reward items
    (or lacks the Noah cost) keeps the quest and tries at its next visit; the
    hand-in is all or nothing, in the bot's memory, saved in one transaction
    with its bag and Noah.
  - Progress: a kill counts for the single bot that did the most damage of all
    hunters (a tie goes to the lowest id) and more than any player or party
    (the player rule: the top damage dealer and its party in range), through the existing natural kill credit; the
    credit goes to every member of the group that earned it. Counts cap at the quest's count. Items are real bag items
    from the real drops (`distribute`); the items an active quest needs are
    kept: only the count an active quest still needs is protected, the
    surplus may be sold. A reward stack above 9999 is split into stacks; a
    hand-in whose Noah would pass the cap is refused (not clamped) and waits.
    Experience is applied once the bot has its data back, so it follows the
    natural level cap, not the seeded one. Party bots hand in at logout or
    arrival like the others, and an arrival does its visit.
  - Spots: a spot whose safe monsters include one of the bot's quest targets
    (`NatData::targets`: kill targets not yet done and droppers of items not
    yet collected) scores three times higher and, while any such spot exists,
    is the only kind chosen among the spots with room (`best_spot`; a spot
    `spot_fits` refuses is skipped even for an XP or Noah quest, while a
    gear-upgrade quest's spot stays open to any number, owner rule); taking a quest whose monsters are
    elsewhere ends the stay in the current spot. A bot hunting alone there then
    attacks those monsters first (a party hunts what any member's
    quest wants), and any other safe monster when none of
    them is free (so a crowd never stands idle next to live monsters). Only the monsters the danger limit already
    calls safe count, so a quest never moves a bot onto a monster it cannot
    handle. A quest spot that is crowded out (under 30 % of the monsters a bot
    needs) does not hold the bot; the ordinary crowd rule applies. A watched
    party hunts the members' quest monsters too, and a bot in a party is
    not dropped from a quest as unhuntable. The ignored test
    `natural_quests_and_gear_simulation_on_a_save_copy` (`SIM_DB`, `SIM_HOURS`,
    `SIM_NATURAL`, `SIM_GEAR`) prints quest and gear statistics per level band.
  - Visits: besides crowded bags and supplies, a bot goes to its town when a
    quest is finished (after the 20-minute cooldown of a visit) or when it
    could take quests (at most every 15 minutes; an Eslant bot uses Moradon). A
    finished quest sends it, from a party too (it leaves it), to the town of
    its NPC (its homeland town or Moradon, through the gates); a quest whose
    town it may not enter is given up at its next visit.
  - Eslant (zones 11 and 12): its NPC stands beside the arrival point and gives
    six quests of 250 kills for 19 to 40 million experience (levels 61 to 69)
    and, at level 70, one that asks for one kill each of four single monsters
    marked `[Quest]` (level 160, about 120,000 HP, back after eight hours) and
    pays a class weapon or shield with the bot's name. A bot of the level that
    hunts alone in its homeland or Moradon walks there now and then for a quest
    it has not (`eslant_due`: first within 45 minutes of its login, then every
    1.5 to 3 hours) and back; the visit there handles quests only. They are
    treated like gear quests (their own spots, kept at any level). Their spots
    are open from the quest's level to 80 (Chipotera from 65, Crimson Wing from
    72, `ESLANT_FLOOR`) and want six members, eight at a `[Quest]` monster,
    which is a spot only while it lives. Level bands of Eslant spots come from
    simulated parties, level by level: where deaths cost more experience than
    the kills pay, a spot opens later. For the ordinary spots migration
    `077-eslant-spot-levels` does that: Karus Brahman 65 to 73 (El Morad stays
    62 to 73), Paramun 73 to 80 and Stone golem 72 to 80.
    `gather_quest_parties` calls the party together outside Eslant, always with
    a priest, and it goes there as one (`regroup_to`) and stays together for
    2.5 hours; when too few arrive they choose another spot at once. An Eslant
    quest is not given up while its monster is dead, and takes none of the
    three (or eight) slots of the other quests. The spots of `ESLANT_OPEN` (Dragon
    Tooth commander, Troll and Apostle from level 61 and Doom
    Soldier from 66, as simulated parties below died too often there) are also among the spots any party of
    six with a priest chooses from at random (`open_to_parties`).
  - Startup: `natural::load` also requires migration 057 (and 058, below) and fails loudly
    otherwise.
- Clans (`hunt_clans.rs`, tables `natural_bot_clans` and `natural_bot_pals`,
  migration `058-natural-clans`; natural bots only, seeded hunters never join
  one). The clans are real rows of `clans` (ids from the nation's real range,
  unique names, ranking, name over the head, `clan_ranks`), made and used with
  the real rules from `clans.rs`: founding needs level 20, 500,000 Noah, a bot
  standing in its homeland town and a free valid name (1 to 20 printable
  characters); invitations stay within a nation and below the real limit of 36
  members. A bot has no character row, so its membership cannot be a row of
  `clan_members` (it points at `lobby_characters`): `natural_bot_clans` (name,
  clan, rank 1 leader, 2 assistant, 4 member) holds it instead, and the
  online bot's hub session carries the clan data players see (the user-in and
  the `3C` join, leave, rank and founding packets go to players in view). The
  clan ranking counts each bot member as 300 points like a player without a
  loyalty row (an empty clan has none); bot clans compete with the players'
  clans for the five ranking symbols of their nation. Not covered: clan funds, marks, alliances and wars of bot
  clans (nobody can ask a bot for them), and a bot clan has no player member
  (players join only through an invitation of a real leader, which a bot never
  sends). Bots never change a player's membership, rank or clan; a clan with
  a player in it is never ended by the bots.
  - Cycle every 30 s (`Squad::clan_tick`, after the step, db then hub lock),
    each action one transaction. Founding: a bot of level 20 or more in its
    homeland town whose Noah covers the cost at most 60 % (so it is never
    bankrupted), one in 10 cycles (one in 40 when its nation has a clan with
    room), while a nation has fewer clans (with a member that may play) than
    the larger of two and a third of its bots that may play. Inviting: a clan below 8 members (the soft cap; the real limit
    is 36) with an online leader or assistant takes the clanless bot of its
    nation that hunted longest in a party with its members (partners are
    tracked in seconds, saved every five minutes, never above 4,000 pairs);
    a partner of at least five minutes joins with odds 1 in 3 per cycle, a
    stranger 1 in 12, so most bots end up in a clan and partners share one.
    Proximity is not required (bots cannot walk to each other for it). A
    clan of three gets one assistant. A member leaves rarely (about every 50
    online hours); it can be invited again.
  - Parties prefer clanmates: when a party forms, the anchor's clanmates are
    picked first (after a missing priest).
  - Leadership and removal: a bot over the administrator's count only stays
    away; it keeps its membership, so lowering `op bots natural` (even to 0,
    or a count that failed to read) and raising it again keeps every clan and
    member. A membership ends only when the identity exists nowhere (not
    logged in, not benched) for three cycles in a row and its `natural_bots`
    row is gone, so a saved bot the loader skipped this run keeps its clan. A leader who is not logged in (resting
    on the bench) keeps the rank and is leader again when it returns; meanwhile,
    when no leader or assistant of the clan can recruit (online, alive, not leaving or
    at a stall) the highest-level member that can is made an assistant (rank 2, as
    a player clan's assistant; the real clan allows three, one bot-appointed
    assistant per clan is used here, an assistant that can recruit is used first and an
    appointed one that comes back is reused; one away for ten cycles gives way
    to another member). When the leader is back the appointed assistant is a
    member again. The appointments live in memory (after a restart an appointed
    assistant stays one); rank changes reach nearby players through the clan
    fame packet of `reconcile`. Invitations go through an online leader or assistant, so the assistant
    recruits; a clan with nobody online is dormant. Leadership passes on only when
    the leader's membership ends (`remove_member`). When the last
    bot of a clan goes, the clan is deleted unless a player belongs to it
    (then only the bot rows go). A clan row removed elsewhere drops the bots'
    rows at the next cycle.
  - Admin tool: bot clans appear in its clan filter list (they have no
    characters); bots are not characters there.
  - Startup: `natural::load` also requires migration 058 and fails loudly
    otherwise; the clan book is read once per start.
- Builds (tier 6, `hunt_builds.rs`; natural bots only, seeded hunters keep their weighted
  allocation and skill rules): a natural bot spends the points a player has, computed
  from level, spec, race base stats and its persisted seed (so a bot is rebuilt from its
  level at every login, no column needed, and never loses a point).
  - Stats: the creation 10 points, 3 per level through 60 and 5 after
    (`stat_points::stat_budget`). Warrior and rogue: HP 90 by level 45, HP 95 by 60,
    every other point STR (warrior) or DEX (rogue) until 255, then HP. Mage: INT and
    MP to wear the +8 Chitin robe, then the +8 Shell robe, then half HP, half MP.
    Priest: STR 58 first (the starter mace and shield), then STR and INT for the +8 Chitin armour, then the +8 Shell armour, then all HP.
    The goals are the item table's own requirements (a test checks them against
    `Catalog::stat_needs`; item bonuses do not count). Owner decision: the milestones
    stay at the earliest possible levels. The mage Chitin robe needs 144 points (INT 160,
    MP 104) and the priest Chitin armour 158 (STR 104, INT 174), but level 45 has 142,
    so they are worn from level 46 (mage) and 51 (priest). The Shell pieces are
    master-class items, so they are wearable from level 60 (the stat goals are met
    earlier: mage 51, priest 57). A bot closes a goal in proportion to its deficits,
    so the lower armour tiers open on the way.
  - Skill points: 2 per level from 10 (the player rule), spent main tree first (a tree
    takes at most its level in points, as the player rule), then the second tree;
    from 61 the master tree takes its points first. The master passives
    count as for a player: 10 % less damage from 5 points on, 15 % from 10. Master skills that
    need no scroll item (for example the priest's Helis) join the kit when opened; the
    scroll-fed ones are not cast, except the mage's Absolute power (owner decision: only
    mages use their Master 2 skill, the others' are useless for grinding). At level 62 a
    natural mage gets the Absolute Power Scroll once (at load and on level-up, at the next
    fit if the bag is full); it is an ownership requirement, never consumed, and with the
    class stones (379059000..379066000 hold the four stones and the four Master 2
    scrolls, `is_supply`) never sold, stored, stalled or traded.
    The mage buys Stone of Mage with its potions at a town shop that sells it (topped up
    to 40 below 20, only with the skill opened and the scroll carried), and `cast_power`
    keeps the 30 s buff up while it fights (one stone per cast, the table's mana and
    recast, a quarter of its mana kept for spells; no stone or no scroll, no cast): spell
    hits add the buff's share of its charisma, as the player rule; death or a zone
    change ends the buff. The 70-80 skills a player opens by quest (Howling Sword, Hell
    Blade, incineration, Superioris and the like) are open to a natural bot by its tree
    points alone, with no quest, unless they are scroll-fed (players in the party get
    Superioris and the like; fellow bots still get the older buff list). Trees: warrior attack/defence; rogue 70 %
    assassin or 30 % archery, with explore second; mage 80 % fire / 15 % lightning /
    5 % glacier, glacier or lightning second; priest
    buff main, heal second, and only Malice (3 points) of the debuff tree at a
    seed-chosen level in 30-40. At level 80 (142 points, owner rule, `builds::goals`):
    warrior attack 80, defence 55 and master 7, or defence 52 and master 10; assassin
    80, explore 52, master 10; archer 80, explore 48, master 14; mage 80, second
    element 47, master 15; priest buff 78, heal 60, Malice 3, master 1.
    Instantly Magic (15 master points): a mage casts it when its hardest spell has just
    gone on recast, and that spell again at once (`cast_instant`). A priest heals the
    whole party (heal 57 and 60) when three members or more need it. A mage takes its
    second element to 45 at 62, before the master tree goes on (master 2 at 63).
  - Mage parties (`hunt_mages.rs`, owner rule): now and then five or six mages with an
    ice area spell and a priest of a level (in the homelands with one more of the party: a
    second priest, a warrior or a rogue, by chance; the last two stay behind the mages and
    do not fight; in Eslant with one or two priests) meet at a spot of slow monsters
    that stand in packs, for 35 to 60 minutes: Uruk Hai (levels 55-64), Uruk Blade,
    Harpy and Stone golem (55-74), Uruk Tron and Raven Harpy (55-80), Giant golem
    (62-80), in the homelands and in Eslant (from 60). For Harpies one member at least is 60 or
    more. Crimson Wing (72-80) and Falcon (75-80) only in disguise: every member uses a
    Transformation Scroll at the spot (`forms`: Kobold, Skeleton knight or Burning skeleton, a warrior or mage also
    the Orc bandit officer of its kind, an archer always the one with the bow; it gives up its
    buffs for it, `Brain::wear_form`), so that no monster wakes that they did not strike.
    The disguise ends after an hour, at a death or with the party. Ordinary parties of six
    with a priest hunt the monsters that hit hardest the same way (`party_disguises`): Giant
    golem from level 60, Stone golem and Paramun from 62, Dark stone from 70 and Titan from
    79; without a disguise only from the levels of `PARTY_OPEN` or the spot's band. These
    stand three to five together and a few hits kill a bot,
    but no monster calls the others for help, so only the one they strike comes. Scrolls for
    everybody in the party are enough, who has two gives one to a mate; near such monsters the
    disguise outlives the party. Apostle, Brahman, Troll and Doom Soldier are hunted without.
    In Eslant a bot whose party is over (fewer than three left) never goes to a party's
    spot: it returns to the entrance and waits for another party or zone
    (`lone_in_eslant`). Everybody from level 60 carries two scrolls, for at most a
    tenth of its Noah. These levels are
    the mage parties' own (`PREY`), below the spots' bands for ordinary parties. Packs
    that no hunting spot of the data covers become spots at the start (`mage_areas`,
    `Area::mages`). Owner rule: every spot is open to every party. So a party of six with a
    priest hunts at these too, and below the band of the ordinary spots of the same monsters,
    from the level where the simulated deaths no longer cost more than the kills pay
    (`PARTY_OPEN` in `hunt_quests.rs`). One pack is no spot: the way to it kills them
    (`NO_WAY`). A mage
    party for Eslant is made of those already there, or else called from the homeland and
    Moradon and formed when they have arrived; not to a spot where a party hunts (in the
    homelands such spots come last).
    The monster a nation's mage party
    hunted longest ago comes first, and of its spots the one visited longest ago. A
    nation has up to three such parties at a time, each at a spot of its own; the next
    one is made 8 to 20 minutes after
    the last (the first 10 to 40 minutes after the server start), and a bot is called
    again after three hours at the earliest. Only bots with 35 minutes
    of play left are called, and the balance of the online levels sends none of them
    on a break. An ordinary party of mages and priests at such a spot fights the same way. They stand 23.5 m from the pack's middle and open
    together; one of them (more for a wide pack) opens with an ice area spell
    (33: 40 % speed, 15 s; 45: 34 %, 18 s), and it is renewed 3.5 s before it ends.
    Only area spells are cast, the one with the most damage over all it reaches
    first. They aim where the monsters will be when the spell lands: on their way to
    whom they chase, at their speed and with the slow already on its way; a wandering
    one goes on as it went. One that runs at them is struck slowed or not, one that is
    not after them only once it is slowed. They step back
    before a slowed monster can reach them during the next cast; priests stay behind
    them. They hunt every pack of the same monsters round their spot in turn, listed as
    a spot or not (`mage_packs`: by where the monsters appear, each within 90 m of the
    last, none that others hunt). They open only on a whole pack (one 10 s overdue is
    not waited for), kill all they began with, then take the pack that is whole and
    reached the soonest, and stand ready there. Who is over 40 m away is not waited
    for, a slow one near by for two seconds. Every mage has a place of its own in their line, within reach
    of the pack's middle. A party that did nothing for 20 s before a whole pack (the wait for its monsters does not count) takes
    another side (logged as "a mage party stood still"), and a monster after them that
    no spell reaches is left alone for a minute. The damage
    over time of the 60 and 70 area spells is not applied, as with every bot spell.
Migration `059-natural-builds` re-rolls the
    spec of existing natural rogues and mages to these odds (stable from the seed);
    new bots roll them (`roll_spec`).
  - Skills: `Config.real` holds, per class, the skill table's plain attacks, single-target
    priest heals and Malice. A natural bot carries only what its level (base tree) or
    tree points open, with the table's mana, cast time and recast time and, for
    melee and arrow skills, the table's damage percent (arrows only with a bow, blade
    skills only without), its flat damage and its own hit roll (some never fail).
    Mages, assassins and priests attack with the ready skill of the most damage for
    its time (`builds::best_skill`), a plain swing when none is better; every other
    attack of a priest costs a third of that skill's mana at most. A mage casts the
    next spell 200 ms after the last. The weapon's delay is counted from when the
    last attack was due (`Brain::attack_due`): counted from the tick it fell on, a
    1.1 s weapon struck every 1.5 s and a 1.5 s one every 2 s. A bot that casts or
    shoots without a break leaves a gap to drink below 35 % (`Brain::thirsty`).
    A warrior does not mix skills (owner rule, `builds::warrior_skill`): half its
    attacks are its good skill, half the hardest hitting fast skill at a third of that
    mana or less (a plain swing if it has none). The good skill is the hardest hitting one with a recast of a second or less;
    when the last skill it opened has a longer recast, that one goes first whenever it is ready.
    Without the mana it takes a cheaper fast one or a plain swing.
  - Priests heal below a per-priest 70-80 % (a little different each decision), with the
    smallest opened heal that brings the member to about 95 % (else the best one) and
    buff with the buffs their buff-tree points opened (also the tier 5 favours). Priests of a
    party with players (`humans_auto`) heal and buff the players the same way: a hurt
    player below the priest's threshold gets the heal, a player missing the HP, armour
    or resist buff (once it has run out; the game refuses an active category) gets it, each as a favour task (range and
    death checks, mana, saved in a transaction, hub copy and refresh). A priest
    in a party with Malice casts it on its target about 15 % of its swings (real mana
    and recast); the world applies it as the same armour curse a player's Malice puts on a
    monster. A lone natural priest may fight; `seat_lone_priests` still joins
    it (never held back by the 5-minute party cooldown) to any natural party without players, with room and
    no priest in its zone and nation within twice the party level spread (it walks to the
    leader's area like a member), else forms one with the lone natural bots of its area.
    With no partner at all it waits where it is, idle, until its session ends and its day's
    budget drains; it logs out like any bot.
  - Mixed natural parties: priests focus on healing, buffs, curses and following
    damage dealers; solo priests fight. A rogue with active Wolf does not
    repeatedly pay to cast it; a party Wolf paid for a player also reaches
    nearby bot party members. Natural bots vary ready offensive skills where
    possible. After a party dissolves, bots reassess their own hunting spot;
    30 seconds without an eligible target prompts early reassessment and
    temporarily avoids the old spot.
  - Gear (`NatData::gear`, `better_slot`): only items the real stats, class and level allow
    (a bot strips what it can no longer wear at login). Warriors choose one-handed
    or two-handed per seed as a preference only: the stronger hands win (see Weapons
    below; a two-hander or a second weapon sends a worn shield to the bag).
    Priests always want a shield; a warrior holds one only while it has no second
    weapon (owner rule: its hands go by attack). Rogues (not archers)
    and warriors without a two-hander also hold a second one-handed weapon in the left hand (best
    in the right, second best in the left, swapped when the left one is stronger; a
    better find pushes the old main hand over;
    never beside a two-hander or bow). One rule holds for every way an item gets
    worn (`hand_conflicts`/`enforce_hands`, run at every refit and login, so a
    saved set is repaired too): a bow or two-handed weapon (the item table's
    two-handed flag) leaves the other hand empty, a shield never sits beside
    one, a bow is worn only by the archer build, and a mage or priest holds no
    left-hand weapon; the displaced item goes to the bag, or the inn when the
    bag is full, never lost. Armour and
    accessories are compared by one score (`GearPref::item_score`, tenths of a defence
    point): 10 per point of defence and attack, plus the job's stat bonuses from the item
    extension (`stat_score`): main stat 3 defence points per stat point (STR warrior, DEX
    rogue), STA 2 for a warrior and a rogue (owner: main stat and health are
    judged together, two points less of the one for four more of the other is a gain), flat HP 0.1 (mage MP 0.2, priest MP 0.1), stats the
    job does not use nothing. An armour piece must beat the worn score by more than 5 %
    (hysteresis); an accessory by any amount. So a Royal Knight Pauldron (94 defence, DEX 7,
    HP 30) beats a plain Rogue Chitin +5 (110 defence) for a rogue by 7 %, while a gap of
    about 40 % in defence still wins over the stats. Weapons of a warrior or rogue count
    every element (fire, glacier, lightning, poison) next to the attack, a mage's its main
    element only. Shops, loot, stalls and
    quests all use `better_slot`. A mage's weapon (usually a staff, any kind it may wield)
    scores attack plus the damage of its main element only (fire, glacier or lightning by
    spec; Item_Ext columns 21 to 23), and the shop buys the best score it can afford, not
    the dearest. Anvil upgrades (`next_upgrade`) are taken when the job's score rises, so
    an accessory is enchanted with the stat of the job and an alteration scroll that adds
    a stat or element is used; two-ingredient conversions are not done by bots.
- Bots talk in all chat (`hunt_talk.rs`, owner rule), in Turkish or English by bot
  and only near a real player: a line every 90 to 240 s per player, the same bot at most
  every 20 minutes. The same words are not heard again in a zone for 45 minutes, nor the
  same request in other words for 12; with nothing new to say they are silent. They look for a priest, members or a party, name what their stall
  sells, tell a result from +6 on and call for help in a war zone. The nearest bot
  answers a player's greeting, "how are you" and "slot full?" (`talk::heard`).
  Whoever takes the monster a group is fighting hears about it
  (`Squad::note_thieves`): the first one in a minute politely, further ones with mild
  insults, every 20 to 45 s at most. Bots cannot be whispered to and do not trade.


#### Owner rules of the December 2026 pass

- Leaving Moradon: a natural bot whose next spot is in its own homeland
  walks to its nation's gate object (K_OBJECTPOS type 5, matched to
  HISTORICAL_WARP by group: Luferson Castle for Karus, El Morad Castle for
  El Morad) and pays the warp's 5,000 Noah, as a player does
  (`Brain::go_zone_gate`, `Config::zone_gate`). Before, it walked the old
  exit route out of town and vanished there. A bot that cannot pay the
  whole fee pays what it has; the old exit is used only when no path to the
  gate exists.
- Gear rating per class (`builds::stat_score`): warriors weigh STR, then
  HP; rogues DEX, then HP; mages HP and MP with INT only as gear asks;
  priests HP and INT. A priest weighs defence fifteen times its attack
  (`item_score`). An accessory with more of the wanted stats replaces a
  weaker one. The stat of the job comes first (owner rule,
  `GearPref::main_stat_first`): an accessory with STR 3 or more for a warrior,
  DEX 3 or more for a rogue, beats every one without it, such as a Platinum
  Earring (STR 5, STA 5) on a rogue; among those the whole score decides.
- Weapons: only a mage holds a staff (owner rule; no staff names a
  class, so the equipment rules alone would let a warrior use it). A warrior
  or mage takes a two-hander when it beats both hands
  (`hands_score`: the main weapon, plus half the attack and all the element
  damage of the off hand, as the server adds them up). One-handed weapons of
  a warrior or rogue are never judged one by one: `best_hands` takes the pair
  that adds up to most of those worn, in the bag and, at a town visit, in the
  inn; a quest reward, shop or stall weapon counts when the pair with it
  is better (`better_slot`). A pair must beat a two-hander by the 5 % margin,
  and a warrior with a
  two-hander keeps its best one-handed weapon until a second one completes the
  pair (`keeps_partner`). A mage's staff counts attack and all its element
  damage together; a priest's weapon counts what it defends (defence and the
  priest's stats), its attack only between equals. Element damage counts for warriors and rogues
  what it really adds next to the attack (`GearPref::worth`, `element_worth`):
  a hit adds the element once, less the monster's resistance, while stats,
  level and skill percents multiply the attack. The values come from the mean
  armour and resistances of the hunting zones' monsters per ten levels (`PREY`)
  and the mean skill percent of the build: more than a point of attack for a beginner,
  under a fifth of one at level 60 (so a Mirage Dagger +3 is held over a
  poison Stiletto +8). Before, it counted half a point at every level. Bows are
  never paired.
- A natural bot's hit adds the fire, ice, lightning and poison damage of its
  equipment less the monster's resistance (`Power::elemental`), as a
  player's hit and scaled spells do. Before, element weapons gave it nothing.
- Archer bows: `better_slot` counts a bow for an archer (any usable bow
  when it holds none, else one that beats its bow), so shops, gear quests
  and stalls offer it bows too. Before, only `take_bow` looked at bows, so
  quests paying a dagger or a crossbow were judged as no gear and given up
  once outgrown, and an archer could stay on its starter knife.
- Archer attack (`builds::archer_skill`, owner rule): the strongest single arrow
  at a monster more than 6 m away; after that first shot an archer with a volley
  skill steps up to 3 m and shoots volleys, half of them the strongest it has
  (Arrow shower), half the cheapest (Multiple shot), so its mana lasts. It opens
  from 8 to 11 m and runs in while the first arrow still flies. Arrow skills have
  no recast, so they follow each other at their cast time (1.3 to 1.5 s, not the
  bow's delay, which is the basic shot's); the next is drawn in the tick the last
  one lands, and given back (mana, arrows) when that one killed.
  Every arrow rolls its own hit, spread and elemental damage like a player's
  (`Power::arrows`); before, one roll decided a whole volley and the elemental
  damage counted once.
- Quest choices (exchange kind 12): the class's own kind of reward wins
  first (`NatData::fits_class`: an archer's bow, an assassin's non-bow
  weapon, a priest's shield, a warrior's or mage's weapon), then its value
  to the bot, then the weapon score.
- Quest spots: migration 070 adds ten natural spots (Dark Eyes, Skeleton,
  Lard Orc, Scolar, Kongau and Burning Skeleton, by nation) for the armour
  and weapon quests whose monsters no spot of the quest's nation held, so
  those quests were never taken (Lard Orc and Burning Skeleton need a
  party of four). Migration 074 widens the Lard Orc spots from 30 to 58 m: the
  Orcs spawn in two fields and about half stood outside. A spot whose monsters
  all stand outside for a moment keeps its last profile (`refresh_profiles`).
- Party summons: a party mage standing at the spot summons a member still
  walking there more than 100 m away (`Squad::party_summons`, once a
  minute per member), with the real summon spell and mana. Rogues cast
  Swift on party members while walking too: a priest first, then the nearest,
  themselves last, so they do not run ahead of the party (`swift_first`).
- Rare bosses (owner rule, `hunt_raids.rs`): once a day, from 22:00 to 23:00 local
  time (never in the first 20 minutes after a server start), natural bots are gathered for each living rare boss of zones 1, 2, 11, 12
  and 21. One party of bots up to level 54 goes for a boss below Attila (20 to 45
  for Kekurikekukaka), two of level 55 and up for Attila, two of level 65 and up in
  Eslant and three for Troll King, Talos, Snake Queen and Harpy Queen; a boss that
  asks for more than one party gets one extra when enough bots are free. A party has
  seven or eight members, the highest levels first, with a priest, two when there
  are enough. The parties meet at the nearest hunting spot 70 m or more from the boss
  (15 minutes at most) and go in together (20 minutes at most). A bot that dies
  comes back while a member of its party still stands, on foot or summoned by the
  party's mage; a party whose members are all dead goes hunting as usual. No boss and no bot is tried twice a day: table
  `natural_boss_hunts` (made by the server, kept 30 days) holds the day's tries over
  a restart. A hunt that never went in does not count and is tried again after three
  minutes. A bot on a hunt takes no trips and changes no spots; the world refuses
  the strikes of every other bot at a rare boss (`BotStrike::raid`). The log has
  "natural bots gather for a boss", "attack a boss", "killed a boss" and "gave a boss up".
- Loot: Gavolt scales and wing, Blood and Bezoar of Glyptodont, Zombie Eye
  and Cursed Bone go straight to an NPC when it pays more than 4,000 Noah a
  unit (`NPC_DIRECT`); cheaper ones keep the usual ten. Plain gear an NPC
  shop sells (`Economy::plain_shop_gear`) is never stalled or bought for
  resale.
- Stall messages: migration 069 adds Turkish and English market calls to
  the merchant message lists (ASCII, at most 40 characters).
- Keilan: migration 068 sets prototype 256's health back to the original
  1,610 (the template had 13,420).

- Border Defence War (owner rule, `hunt_war.rs`; the event itself is in
  [events](events.md#border-defence-war-zone-84)): while sign-up is open, natural bots
  sign up behind the players, each in the bracket of its level. Only bots hunting at an
  ordinary spot are taken: not on a quest spot, a boss hunt, a mage party, a town trip or
  in a party with a player, and with potions left. Both sides get the same number, at most
  64 per bracket (eight rooms of eight), at least four when no player waits; every room side
  has a priest, two when there are enough, and warriors, rogues and mages in turn. Who was
  there least often in the last five days comes first, then the lot decides (owner rule:
  the chests are not always for the same bots). The list is renewed every five seconds until sign-up closes.
  - In the room the bots of a side form a party of their own, and a player of that side
    without a party gets a place in it as soon as its client has loaded the map (once: who
    leaves is not asked again). The party ends with the war. Bots answer a player's party
    request only inside their own room, as all rooms share one map.
  - Priests buff first, from six seconds after the entry, and the side waits on its terrace
    for the buffs (ten seconds into the fight at most). Then they keep within 8 m of the
    place where most of their side fights, and heal. The others fight an enemy (player or
    bot) within 30 m, the near, weak and already attacked ones first, else the enemy
    monument; about a third goes for the monument and turns only on enemies within 9 m, and
    every fourth goes back when enemies stand near its own monument. A group that outnumbers
    the enemies near it by two pushes on to the monument. Mages cast their single
    spells first; an area spell (Nova, Inferno and the ice ones) takes four enemies or more
    together, or two while the good single spells are on recast (owner rule). The dead return
    at their side's start and go down in threes, or after six seconds. For 15 seconds they
    blink like a player: no target for anybody, and they strike nobody
    (`Brain::war_blink_step`).
  - Damage, misses, spells and lasting damage follow the player-against-player rules
    (`pvp`), for bots against bots as well. A player can hit a bot only in a room of zone 84
    and in Ardream, Ronark Land and Bifrost (`pvp::opponent`); everywhere else bots stay out of reach. A bot killed by a player pays
    NP like a player and scores for the room; a bot has no NP to win or lose. Stuns and
    slows hold a bot, other curses do nothing to it, and bot priests cast no malice there.
  - The two starting terraces are left down a bank nobody climbs, and the gaps between the
    monument yards and the field are narrower than the walking grid: both are listed in
    `hunt_war.rs` (`BANKS`, `GAPS`).
  - After the result each bot gets what the room pays players (the chest; no NP), returns
    whole to the town of its spot and hunts on. A bot loses no experience in the war, and
    a restart during it brings the bot back where it was called from.
  - Log lines: `natural bots sign up for the Border Defence War`, `natural bots enter the
    Border Defence War`, `natural bot rewarded for the Border Defence War`.
- Natural bots at the level cap (80; owner rule, `hunt_veterans.rs`): experience is of no use
  to them. Between the outings of all to Ronark Land they go by themselves, 10 to 20 minutes
  after the last one, as many of each nation; from five of a side with a priest they make
  parties of their own, which stay twice as long, and a side with one of them always goes for
  a boss it can beat. Their session does not end with the outing. When the Border Defence War
  signs up they come home for it. In the war, Bifrost and the boss hunts every second place
  is theirs and the others stay for lower bots (`share_places`), however many are at the cap;
  among each it is the lot, and for the war and Bifrost who was there least often. Their
  day starts between 08:00 and 09:00 local time, so that its 15 hours or more hold all of
  these. A group of them chooses among the spots whose loot is worth at least half of the
  best one's in an hour (`refresh_riches`: average loot at market prices, respawn and time to
  kill), quests aside, and goes to a quest spot of Eslant only with six or more. In about
  every fourth hour one without a party joins a party in its zone with a lower member of its
  clan, all of whose members are 54 or above.
- Between those outings bots go to Ardream and Ronark Land by themselves (owner rule,
  `send_strays`), from 5 minutes after the server's start, one to four parties or loners of
  each nation every 60 to 150 seconds. Who has a reason goes (`drawn`, by a lot per hour): at
  the level cap with 5 million Noah (75 %), more groups at its spot than it has monsters for
  (60 %), its break within 45 minutes (50 %), no quest left to hunt for (15 %); a party when it
  holds for all members. Their number has no limit but the zone's 60 or 150 a side and 24 more
  than of the other nation. With fewer than 12 of a nation there anybody goes, a whole party
  when nobody hunts alone. Of the loners a quarter keep to themselves, the others join a party
  of such bots, up to 8, a priest where there is none; from five with a priest it may hunt
  monsters. They stay 20 to 45 minutes, those at the cap 60 to 120, enemies there or not, at
  most to their break, and then go on with their session. The parties that hunt for experience
  there are apart from all this.
- Ardream (72) and Ronark Land (71) (owner rule, `hunt_fields.rs`): natural bots go there
  in the break at the end of their session, those of level 60 and above to Ronark Land,
  those of 50 to 59 to Ardream (weaker ones died at once there). Every so often (Ardream 25 to 60 minutes after the last
  outing, Ronark Land 35 to 80, never in the first 20 minutes of a server run) as many of
  each nation leave their ordinary spots together, those nearest to their break first (it
  may be up to five hours off, ten for Ronark Land, so that a fresh server run fills an
  outing too), at least three and at most 60 (Ardream) or 150 (Ronark Land) a side, stay
  20 to 35 minutes and take their logout after it. They
  come home early when out of potions, after ten deaths or when a war closes the zone.
  Nothing starts while the Border Defence War is announced or fought.
  - Owner rule: not everybody above level 60 hunts in one place. Up to five parties of each
    nation (`send_grinders`, `Group::grinds`) hunt Ronark Land's monsters for 60 to 120
    minutes, outing or not: whole parties of six to eight of level 60 and above with a
    priest, taken from their spots one at a time, 15 to 30 minutes at a pack. They fight
    whoever comes near, a death there costs no experience, and they go back to their spots
    without a break, sooner with fewer than four left or when `op pvp off` closes the zone.
    In a simulation of 45 minutes they won about three times as much an hour as in the
    homelands. Log line: `a natural party goes to hunt for experience`.
  - Each side forms parties around its priests; a few, rogues first, go alone. About a third
    of the full parties hunt a pack of monsters of their level, another one after five to ten
    minutes and often one that the enemy hunts (no pack belongs to anybody); the others look for enemies: in the middle of the zone, before the towns, at the
    enemy's hunting parties and now and then at the edges. The place most of them look at
    changes every four to eight minutes. Mostly, though, a group walks to where the nearest
    enemies are (within 400 m), and after them when they move on. The heart of the zone
    (`Field::bowl`) is not left empty: with fewer than four of a nation's groups there most
    of its others look there next, and stay one to three minutes, walking about.
  - Owner rule: they are people, not one army. A group that has 60 m around it at least three
    enemies and half as many again as friends beside it does not run into them: it falls back
    65 to 120 m, not through them and not where others of its nation are, calls for help,
    and then stands its ground for 25 seconds at least (`fall_back`); nor does it choose such
    a place as its goal. One on its way back to its party turns round before a crowd too; the
    returned dead wait up to 20 seconds at their town for two others. Nobody
    stands there to be killed: whatever the odds, a bot fights back against who hits it (up to
    55 m off) or comes within 12 m, and a priest who is hit steps aside (`dodge`). Parties side by side for eight seconds
    with one aim part. Friends in need get one party, which goes on afterwards. Everybody
    sees an enemy after 0.2 to 1.6 seconds, chooses its own target (not more than a few on
    one) and keeps its own distance from the leader.
  - Among enemies only a rogue has Swift, on itself; all others go at the ordinary pace of 45
    (owner rule: warriors were too fast), in the Border Defence War and Bifrost too. A
    player's Swift still works on them.
  - Owner rule: they do not crowd or walk one line. Every group of its own nation at a
    place or on its way there makes that place 90 m farther off, and enemies whom one goes
    for are left to it unless another is already near (`crowd_at`); a goal more than 130 m off is reached past
    a place aside of the straight line, the emptiest of some (`pick_way`); the corners of a
    long way stand 7 m off the walls (`off_the_walls`); the members walk 4 to 13 m
    from their leader, each at its own distance. Ronark Land's sides set out over 100 seconds.
  - When the other nation has nobody left in the zone for a minute, bot or player (an
    administrator does not count), those who came to fight go home; a party at its monsters stays.
  - Nobody goes within 125 m of the enemy's town and its towers, nor by a pack far above the
    party's level, nor stops within 20 m of a living boss or passes one within 12 m (the bowl
    in the middle of Ronark Land is the home of nearly all of them: they stand between them
    there). A party that lost more than half gathers before its own town first.
  - They fight by the rules of the Border Defence War above (targets, buffs, healing, swift,
    area spells). They take on one or two enemies more than they are themselves at most,
    and somewhat more when attacked. The dead return at their nation's town; a mage of the party summons them when
    no enemy is near. A death costs neither experience nor Noah.
  - Bosses are left alone, but two parties of a nation near one they can beat may go for it
    together, once in an outing at most. While they fight it the two nearest parties of the other
    nation within 350 m that are not beaten come to take it from them, each from its own side
    (all of them made one crowd). The box is for the bot
    that did the most damage, and so for its party.
  - Whoever sees an enemy within 35 m attacks, on the way, at monsters and at a boss too,
    unless the enemies are too many.
  - Players and these bots can fight each other, with the zone's NP for the player. Every kill
    of one nation by the other there, player or bot, is told to the players in the zone:
    `X killed Y.`
  - Log lines: `natural bots go out in their break`, `natural bots go for a boss together`, `natural bots go for the enemy's boss`,
    `a kill in an open war zone`,
    `the natural bots' outing is over`.
- Bifrost (31) (owner rule, `hunt_fields.rs`, `hunt_bifrost.rs`): once a day, from 17:45 to
  19:15 local time, when no event runs, natural bots hunt there for fragments; the gate stays
  open to players all day. Up to 70 of each nation go in, each nation with as many as it
  has. Bots out in Ronark Land, where the gate is, come along; the others come from their
  spots. They appear at their nation's entrance. After a server start they go in 20 minutes
  later, if 20 minutes are left.
  - Only parties of five to eight with a priest go, the strongest bots together. A
    fighter needs level 65, a priest 62.
  - The average level decides where a party hunts, since all monsters there are of nominal
    level 110 and more: Ego 65, Glutton and the Ashitons of the east 72, Wratch 73, Sloth 75,
    the Ashitons behind the maze 76, Lust and Envy 78, Greed 80 (`SLOTS`, `level_for`).
    Beyond the Egos only a party that set out with all eight goes, while six are left. Of the
    places its level allows it takes the one with the fewest parties of its own nation, mostly
    the hardest of these; enemies there keep it from nothing. Once the monsters of a place have killed as many of a party as it has members, it
    keeps to easier places. The guard towers and the chamber bosses are left alone. There is
    no limit to kills or fragments.
  - A party that holds a place attacks every enemy who comes near, whatever the odds and
    without pauses, from 60 m before its place on; on the way it attacks who
    comes within 18 m, unless they are more than it is. Parties
    that lost more than half gather before their entrance until they are as many as the
    enemies among the Egos or nearly all that are near have come (four minutes at most), and
    go back in together, each to a place picked anew. Who died alone waits at the entrance up
    to 75 seconds for the call of the party's mage or for two others to go with
    (`Trip::waits`). Nobody goes home for his deaths.
  - Everybody stocks up before entering, and who runs out of potions or arrows buys more
    with its own Noah and is back at the entrance after a minute; without the Noah it goes
    home, as when the time is up.
  - Roads: the walk map holds the ground alone, so the long bridge between the Egos and the
    Gluttons and the ramp into the maze are laid over it (`Terrain::raise_way`), and the way
    through the maze, whose passages are narrower than a cell, is listed point by point.
  - Log lines: `natural bots enter Bifrost`, `a place in Bifrost is too hard for a party`.
  - A bot's row keeps the place it returns to; `natural_bot_away` holds where the bots on a
    trip or in the Border Defence War are now, for the admin tool (every 5 s, cleared at start).

- Instinct against people (`hunt_instinct.rs`, owner rule: like a real player), in the war
  zones, Bifrost and the Border Defence War. A bot that is hit and nearly dead (below 19 to
  34 % by bot; one in seven never runs) runs up to 9 s to friends who stand farther from the
  enemy, else towards its town, drinks and turns round at 55 %; then it stands its
  ground for 35 s. It finishes a lone enemy that is worse off instead. It remembers its
  killer for ten minutes, prefers it as a target, and a beaten party that has gathered again
  goes back for it four times in five. A bot hit by more than it and its friends can take
  calls for help: up to two parties of its nation within 130 m that have no fight of their
  own go there.
- Waiting at the edge of a spot for its party for more than 10 s, a hunter takes on free
  ordinary monsters near it, outside the spot and no stronger than itself (`hunt_beside`).
- Forgotten Temple (`hunt_temple.rs`, owner rules): 150 to 190 s after the gate opens, so
  that players come first, bots of the bracket's levels that hunt or idle fill the free seats
  with parties of five to eight, each with a priest. Seats left are offered again every 15 s.
  Bots pay no entry fee, keep no player out (the player limit counts players alone) and
  never attack one. Only the highest free levels of each class and nation are considered,
  four bots for each seat and everybody of the last level among them (`strongest`), because
  a temple full of the bracket's lowest levels falls. Among them the choice is that of the
  Border Defence War above: who was there least often lately, then the lot
  (`natural_bot_events`). Mages cast on areas where several
  monsters stand together. The fallen go home; the living get the chest as players do.
- Accessories (`hunt_compound.rs`, owner rule): a bot collects three of an accessory it
  would wear one plus higher, from its loot and from stalls, and compounds them at
  Moradon's anvil by the player's recipe. Only the certain steps up to +3 are done. The
  compound scroll has no source in the world, so bots pay the price in its item row.

### Hunting bots

Owner rule: 250 server-only hunters leave town, walk to a hunting area, fight
ordinary monsters, get hit back, die and come back, so a small server looks
populated. Moradon has 40 (20 per nation), Luferson 97 (Karus; the owner removed a seeded spot of eight) and El Morad 105
(El Morad). Ids 8750 to 8999 (`bots.rs`). A hunter has a name, look, race-legal
class, stats and gear (`Session` mirror in `Hub.hunters`, never in
`Hub.players`) and no socket or account (its progress is saved in the runtime table `hunt_bots`, see Persistence). Counts, rankings,
parties, trades, whispers and player attacks cannot reach it; its target bar
works. `place_hunter` sends user-in `0x07 1` (with its height), user-out `0x07 2`
and the region list `0x15` as players cross its region; movement, rotation,
attacks, skill effects and death `0x11` go through `broadcast_visual`, never
`World.events`.

- Each tick takes one snapshot of the XP and Noah rates before doing world
  or database work. Player rewards and loot similarly release the rate guard
  before accessing the save. Operator changes publish under the database lock
  after a successful commit, keeping concurrent writers in commit order.
- Dress: `bots::dress` gives hunters and merchant bots real `+n` variants
  (`base + plus`: the ext row must be an "Upgrade" row and resolve in the
  catalog). Hunters: +1 to +3 below level 20, +1 to +5 up to 40, +3 to +7 above,
  rarely +8; an armour set is one level, a piece may differ by one. Merchants
  +1 to +8. Chest, legs, head, gloves, boots and (hunters) a weapon are never
  empty: a piece the stats cannot wear falls back to the best wearable tier.
  Archers carry a bow of the level tier (`spec` gear rows).
  After the plain roll, one in three hunters at levels 20â€“40 and two in three
  above 40 try the native elemental weapon of the same family and grade
  (extensions 041â€“048, type 5, positive fire, ice, lightning or poison).
  Above 40, one in six of those tries +8 first. The class, level and stats
  must allow the item; otherwise the original weapon stays. These are local
  appearance odds. The client draws the effects from the real item ID; the
  hunter's hits-to-kill model and merchant stock are unchanged.
- Data (`hunt_bot.rs`, `terrain.rs`): `world_reference_rules` rows `HUNT_BOT`
  from `data/hunt-bots.json`, shipped by `051-hunt-bots`, `052-hunt-bots-looks`,
  `054-hunt-bots-lives` and `055-hunt-bots-natural` (natural-only areas and the Eslant routes, tables of the natural bots) (new rows are inserted; a row that still equals the
  row of the previous revision, kept in `data/hunt-bots-051.json` and
  `data/hunt-bots-053.json`, is replaced; edited rows stay) and
  mirrored in the template: settings (party, heal, experience, area, session and roster values), 50 areas (centre, radius, level band,
  monster prototypes, head counts per nation, at most 10 each), routes (town
  start and waypoints), looks, gear tiers (plain and `spec`), skill rules (job,
  `spec`, skill number, level, and `heal` for priest heals) and name parts. A bad row only disables hunters
  with a warning; `Config::check` verifies each skill exists, is hostile to
  monsters (single target), belongs to the hunter's class at every level, is
  Type 1, 2 or 3 and is within the level's skill points. Zones 1 and 2 have no
  monsters below level 22, so there is no area for levels 10 to 20 near the
  castles; every area reaches level 62 at most.
- Terrain (`terrain.rs`): the client's zone height maps (`.gtd`) and collision
  meshes (`.opd`, via `Data/Zones.tbl`) from `REKO_GAME_DIR` become a 2 m
  walkability grid: a cell is blocked by any face whose own height lies 0.45
  to 2.1 m above the ground there (walls and towers of any size are sampled
  every 0.7 m in 3D; faces taller than 60 m are full-height border curtains),
  by a climb of more than 2 m per cell, and marked covered under roofs. Connected
  regions, A* and string pulling sit on top. The straight-walk test visits
  every cell the line crosses (corners included). A hunter that still ends on
  a blocked cell or cut off from the good ground (`connected` false) walks
  straight to the nearest good point (20 m, region of 2,000 cells or more)
  at its next decision, active or drifting (seeded hunters), before it plans. Without the files hunters warn and
  use straight lines; with them, a hunter never falls back to a straight line:
  when no way exists it idles. Load costs about 0.6 s (debug, zones built on
  threads); routes from the town start are computed once (`warm_routes`, awaited
  off the async workers before the first tick); the ordinary path budget is 20,000
  nodes per tick, with the long-search exception below, and runs on a blocking
  thread. A long search always gets its full allowance, because one cut short would start over every tick. A resting hunter that is hit stands up and fights. A hunter whose target no search can reach drops it for 20 s and releases its claim, and the first searcher rotates every tick. Tick time over 1,200 ticks of 250 hunters (debug build, five squad seeds): p50 8 ms, p95 12 to 13 ms, p99 17 to 18 ms, max 62 to 86 ms, and at most one tick in a row used the whole path budget.
- Leaving Moradon: the town is a closed region (walls, moat). The real exit is
  the southwest gate and a flat bridge, which the grid cannot see, so both
  Moradon routes carry trusted waypoints (`via`, `[x, z, y]` metres, taken from
  captured player moves) that hunters walk literally from the start to
  (265, 302), at the bridge height (8.7 m, interpolated, not the moat floor).
  From the last waypoint a path search reaches the field. Respawn and every
  town-to-area walk use these legs. A test checks that no other leg of any
  area route crosses a collision face at body height. The market plaza is
  its own region; the trusted diagonal stair from the lower town to the
  raised market (8.7 to 13.5 m) follows the collision mesh and is walked in
  both directions for town and anvil trips.
- Party focus (owner: "focusing is always best", any number of members may
  attack one monster; a fast kill halves the damage the party takes):
  `PartyInfo::set_focus` picks one target per party every tick: a player's
  target, else the field lead's, else the monster most members fight (ties: the
  lowest health percent), else none and the lead chooses (nearest). Members
  choose the focus first and it never counts against the per-monster limit
  (that cap, `party_bots_per_mob`, only holds strangers off); a member fighting
  another monster switches to it when it is within 30 m
  (`Brain::switch_to_focus`, not for bots following a player). `fight_back` does
  not pull a member off to its attacker while a focus within 30 m exists (the
  attacker is fought after the focus dies); without a focus the attacker becomes
  it. Priests curse the focus. When the focus dies all members pick the lead's
  next target. The load line reports `targets per party` (distinct monsters per
  fighting party, 1.00 is perfect focus).
- Trips keep the party (owner rule): a natural member that needs supplies, a
  full bag emptied or a quest handed in at its own zone's town (`party_trip`) does
  not leave its party. If enough members stay at the spot (alive, hunting, not on a
  trip or visit, in the zone: at least the spot's `min_party` when it has one, or
  more than half) only it goes, with the town command judged for itself alone
  (`Brain::trip_member`, `sync_party_command`), refreshes and walks or gates back to
  the spot; the others never wait for it and its trip never makes them walk.
  Otherwise every member visits town and returns together. A member already on a
  trip does not count as staying, so two trips in one tick cannot both rely on each
  other. A leader on a trip passes the party's lead on; `field_lead` also takes the
  first hunting fighter when the leader is dead, in town or not hunting. Trips to
  another zone (quest NPC elsewhere, Eslant to Moradon) and parties with a player
  still leave the party (it cannot come back soon). A member on such a trip takes the town command, never a walk to a field shop, and does not count as hunting until it is back at the spot. A full-bag trip comes at most once in ten minutes per member. The lead is not given back by the visit's end: the returning
  member rejoins as a follower.
- Party majority rule (owner): a party member of natural bots at its spot does not pick
  a monster (`Brain::party_gathered`, in `choose`) until more than half of the party
  stands at the spot (within the radius plus 8 m); only members that are alive and
  hunting count in the total (one dead or in town does not hold it up). It stands and
  looks again every second (idle reason "party", reported only while it is really
  holding). The wait ends when any member already fights (an attacked member
  defends itself through `fight_back`, which is not held, and the others join),
  and after four minutes (a member may be stuck): the party is then released for
  that spot and hunts on without waiting again until its spot or its party
  changes. A party with a priest in the zone also waits for the priest, and members
  on their way back from town count as missing. They wait at the spot's edge, never
  inside it: 22 m outside, or before a monster within 18 m (`Brain::edge_wait`). A
  party that has once gone in does not wait there again. Death, a new
  plan and leaving the party clear the wait. A natural priest leading a party
  never leads the way: its members follow the first fighter (`field_lead`),
  else the priest waits by its fighters and they by it and nobody hunts.
  A rare boss hitting a natural bot marks the bot's spot only while the bot
  stands there on a hunt, once per spot.
  Solo bots and parties with a player are never held.
- Idle sample (`hunt_load.rs`, the "hunting bot load" line once a minute):
  `idle_at_spot_why` splits the bots standing at their spot into acceptable reasons
  (party: waiting for the majority; support: a priest on heal, buff and debuff duty;
  ready: the 0.5 to 1 s beat after a kill or an arrival; respawn: every own spawn
  of the spot, found by its spawn box, that reaches the radius is waiting to respawn)
  and real ones (free: an eligible reachable unclaimed monster in view not
  picked; claimed; unreachable; none_off: own spawns exist but none inside the
  radius now; none_missing: no spawn of the spot's monsters reaches its radius).
  `bots_killed_by` counts natural bot deaths per minute by monster, rare boss
  and other. Every tenth minute an INFO line lists the ten spots with the most
  bot-minutes of none_off or none_missing. Measured in the one-hour
  release simulation (750 natural bots, world ticking): before, per sample about
  47 to 51 supporting priests, 35 to 51 ready, 8 to 21 respawn and under 8 real
  (free 0 to 2, claimed 4 to 7), 965 deaths an hour, all by ordinary monsters and
  none by a rare boss (that run's boss pool did not appear).
- Rare bosses (`Squad::avoid_bosses`, every 5 s): a rare boss that kills bots made
  the later sims lose 33 to 51 bots an hour. While one is alive, every spot within its
  radius plus 40 m is marked (`Squad::boss_areas`, apart from the bot's own
  empty-hunt avoidance), the spot choice (`candidates`, `fallback_spot`) leaves
  marked spots out unless that leaves no spot at all, and each party standing at a
  marked spot leaves it once (not again for 10 minutes). A mark ends a few seconds
  after the boss dies or despawns; a boss hit on a bot also marks its spot for a
  minute. Bots in a player's party are not moved. With it the sim lost 8 an hour.
- Behaviour: a 500 ms task. A hunter keeps the level drawn from its area band.
  Idle (a ready beat of 0.5 to 1 s, jittered, after a kill, a rest or any
  walk that ends on a hunt (the spot, a wander leg, a follow), so the next
  free monster is picked at once; the full 0.5 to 4 s only when nothing was
  to do; a party follower with its leader close looks again after 0.6 to
  1 s; a solo bot with no target wanders and moves to another spot after
  30 s), rest below 40 % HP, else the
  nearest reachable monster of the area within 5 levels below to 4 above that
  carries at most one other hunter; otherwise a short wander leg. Contested
  monsters are fought too; hunters compete for rewards (see below). Melee
  hunters stop at reach spread around the monster; archers (12 to 18 m) and
  mages (15 to 20 m) stand off, priests and warriors melee. Moves: `0x06` with the
  point 1.5 s ahead (never past the end of the leg), first packet flag 3, then
  flag 1, a stop with speed 0 at the real position, base speed 45 and height in the
  packet; `0x09` rotation before a swing or cast and when the monster moves.
- Skills: per job and specialisation (warrior; archer, assassin; fire, ice,
  lightning mage; smite, wrath priest), 3 or 4 per hunter by level. A skill is
  staged as captured from a real player and shown on the monster: melee `31 03`
  only, archery `31 01`, `31 02`, `31 03`, spells `31 01`, `31 02` for
  projectiles, `31 03`; the bot stands still while casting and the cast is
  cancelled if the monster is gone (`31 04` with -101 and the serial after
  launch, -100 before). A projectile skill (arrows, and spells whose client
  skill row has a flying effect) ends its hit with `31 04` (-101, serial),
  and a multi-arrow skill shows one effect per arrow. A skill hit, a kill
  included, sends no `0x08`. Seeded warriors, rogues and priests use a skill 60 % of the time, mages
  always, each skill after its own recast.
- Health bars: a monster hunters hit sends no `0x22` damage delta to anyone;
  only a player who targets it gets bar updates (delta 0). Damage hunters take
  sends none either. Hunter damage is stored under the key `#<id>`, which is
  never credited: no character, DB write, message, event or achievement uses
  it. Hunters do compete for rewards like players. A player's or party's
  experience/NP share is its damage over the total damage including hunters
  (`Mob::total_damage_with_hunters`), so a hunter's share is lost. For the loot
  each hunter is its own solo candidate against the best player or party
  (`Mob::hunter_won_loot`): a hunter with more damage than the best candidate
  takes the loot (no drop box, no coins; ties go to the player); otherwise the
  drop is made as before. Quest kills go, as before, to the player with the most
  damage or that player's party members within 50 m, whatever the hunters'
  share. A hunter-only kill credits and drops
  nothing. `Mob::reward_damage()` still lists only the creditable players;
  boss, event and guard monsters are not hunted, so their rewards are unchanged. Monsters see
  hunters as targets (`World::observe_bots`): aggressive ones attack, passive
  ones fight back, and their damage (times `damage_taken_percent`) can kill a
  hunter. A natural bot that stands still (idle at its spot, between fights,
  waiting for a path or in town; not a stall, not walking or travelling, not a
  priest supporting a party) and is hit by an ordinary monster fights back at
  once, whatever the monster's level or spot (`Brain::fight_back`, the normal
  claims and rewards follow); a resting hunter of any kind stands up and fights.
  A rare boss is not in the hunt view and is fought only on the daily boss hunt. A dead hunter shows `0x11`, then respawns at the town start after
  `corpse_seconds` (1-2 s, owner decision: bots get up at once) and walks back. Rare-boss pool members are only fought on the daily boss hunt (`hunt_raids.rs`).
  Guards ignore hunters.
- Abstract mode (seeded hunters only): in a zone without a real player, seeded
  hunters make no `World` call and no broadcast; they only move timers and
  positions along, and the full simulation resumes on the next tick a player is
  in the zone. Natural bots never use it (see above).
- Parties (`hunt_life.rs`, runtime only, never in `Hub.parties`; a player can
  join one, see "Players in bot parties" below): every 5 s, seeded hunters hunting alone in one area
  are grouped until about `party_percent` (40) of them are in a party of
  `party_size` (2 to 5): same zone, nation and area, levels within
  `party_level_spread`, a priest first and distinct jobs before repeats. The
  leader is the lowest job number (warrior first). Only the leader shows the
  native P symbol. User-in carries the flag, and existing viewers receive
  state 6 on formation, transfer and dissolution, as for player parties. A party lasts `party_minutes`
  (30 to 90), then dissolves and its members rest from parties for 5 minutes;
  a shrunken or dead-end party (under 2 members) dissolves at once. Members
  choose spots 2 to 4 m around the leader relative to its facing, with
  ranged jobs and priests behind, melee at the flanks and slight random offsets, re-plan only when the leader moved more than `party_leash_m`
  (8 m), wait up to 30 s for a straggler more than `party_wait_m` (16 m)
  behind, rest together (the leader holds up to 25 s while a member rests),
  prefer the leader's target, then a party mate's, then the closest eligible monster (up to
  `party_bots_per_mob` (4) hunters per monster instead of the solo
  `max_bots_per_mob` other hunters when choosing targets; self-defence can
  exceed these limits), move to another area together (the leader's timer
  rules) and regroup after a death (the dead member walks back and follows
  again). Loot stays solo: each hunter competes alone for the loot as before.
  XP of a kill goes to the killer's party members within 50 m by the server's
  party rule (level modifier, +30 % per extra member, split by level).
- Priest healing: priests carry up to two heal skills (rows with `"heal":true`,
  appended at the end of the skill rows, Type 3 moral 2, `Config::check`
  verifies them against the skill table). A priest whose party mate (or itself,
  alone) is below `heal_below_percent` (70) within `heal_range_m` (20) casts the
  best fitting heal as a staged cast aimed at the ally (`31 01` with the target,
  facing it, the effect `31 03` after the cast time) and the HP is restored to
  that hunter only. Death or leaving range cancels the heal. A player is
  never a recipient of hunter healing or buffs.
- Support (`hunt_support.rs`) runs only in watched zones. Idle party priests
  give one ally at a time the best affordable flat HP or armour spell within
  their level. Rogues cast Wolf once for uncovered members within 35 m and
  Swift on one ally at a time. Original spell and effect rows supply class,
  points, costs, cast times, range, strength and duration. Casts recheck
  membership, range, life and coverage on impact. Each tick rebuilds
  reservations from valid casts, including all recipients of a pending Wolf,
  then adds new casts as they start. A second caster can help another ally.
  Priests include incoming heals in the recipient's projected HP and choose
  the smallest ready, affordable heal that covers the deficit, otherwise
  the largest available. Another priest can still help if the projected HP
  stays below the healing threshold. Losing the target cancels the channel,
  releases its reservation and refunds the surviving caster's MP. HP adds to current and
  maximum HP, armour affects monster attacks, Wolf increases base strikes by
  20% for 120 s and Swift raises walk and packet speed to 150% for 600 s
  (rounded down and capped at 90). Effects expire without stacking, also
  clearing on death, level rebuild, homeland transfer or logout.
- Attack, heal and support spells spend virtual MP from the hunter's stat
  pool. Every 2 s restore 2% plus one MP (10% plus one at rest). Below 35%
  HP or MP use a virtual potion, HP first, choosing the smallest sufficient
  dose or the largest available (skills 490011–490014 and 490017–490020).
  A priest can heal first. Potions share a 2 s timer. These supplies, like
  arrows and Wolf materials, are simulated, never inventory or DB items.
- Pickup movement follows the actual loot decision, independent of who
  dealt the final blow. Only a winning hunter gets a short-lived destination
  (latest win only, 8 s). After combat a healthy hunter can walk up to 25 m
  toward it on a path no longer than 30 m. There is no box, pickup packet,
  coin or item grant. Guard kills, player wins and player ties give no hint.
- Pursuit uses up to two bounded path searches, trying the opposite side
  when the first fails and the tick has budget. After 30 s without landing
  damage on the same target a hunter cancels, releases its claim and avoids
  it for 20 s. A hit resets this timer, selecting the same target does not.
- Levelling: a kill pays the monster's server reward (`iExp` of
  `MONSTER_REWARD`) with the level penalty of the real rule, the server's exp
  rate and the table `exp_percent` (a share by level: 3 % up to level 19, 1.2 %
  at 20, then rising so that higher levels, whose thresholds grow steeply, still
  gain a level in a few hours); the thresholds are the `LEVEL_UP` rows. Hunters
  in a zone without a player (drift) get an equivalent rate from
  `drift_kills_per_hour` (seeded hunters only). No XP is lost on death. On a level-up the server
  recomputes class stages, stats, HP and skills; the hunter is dressed anew only
  when its gear tier or plus bracket changes (same seed, so the same set), then
  `reintroduce` (user-out and user-in) shows the new look; every viewer gets the
  level-up visual (`0x1b`, as for a player). The cap is `max_level` (60).
  A level table that is missing or incomplete freezes the levels (logged).
- Lives: a session lasts `session_minutes` (3 to 8 h); the hunter then walks to
  town, vanishes and is kept on the bench; after `relogin_minutes` (20 to 120)
  it (or a new hunter, if the bench is empty) logs in at the town start of
  its zone. At `max_level`, or after `life_hours` (12) at level `retire_level`
  (45) or above, a hunter retires for good (its row is deleted and its name
  freed, unless a character took it meanwhile) and a new low-level hunter takes its place. A hunter whose level
  outgrew every area of its zone (`outgrown_above` over the top band) leaves;
  a Moradon hunter also leaves at `moradon_leave_level` (22), and new Moradon
  hunters start below it, so Moradon keeps about 40 hunters while lower ones
  replace those that left: from Moradon it walks out of the south-west gate, vanishes and appears at
  the start of its homeland (Luferson or El Morad) as the same hunter; in a
  homeland it retires and Moradon gets a new low-level hunter. Head counts per
  zone and nation (40, 97, 105) are kept by logins (at most three per 5 s);
  a homeland hunter that arrived from Moradon counts for the homeland from
  the moment it starts walking, a surplus retires the highest level there. Count
  dips of a few hunters are normal while a leaver walks.
- Areas: every `area_minutes` (15 to 60, random) or when the hunter outgrows its
  area, the hunter (or the whole party, by its leader) picks another area of its
  zone and nation that suits all levels, has room (`max_per_area`, 10) and is
  reachable, weighted to bands close to its level, and walks there: back along
  the cached way of the area it stands in to the town start, then along the way
  of the new area (cached routes keep searches short); `town_visit_percent`
  (12) of the changes stop in town for `town_minutes` (1 to 5) first; a natural
  bot's town stop (supplies, quests, an area change) lasts 20 to 50 s.
- Closed zones: during an invasion (`op invade`, guard invasion), a war lockout
  or any closed gate of the zone (`events::Gates`) the hunters of that zone and
  nation leave their party, walk to the town start and stand there; they resume
  hunting when it ends. Hunters are never placed in an event zone.
- Persistence: the runtime table `hunt_bots` (created by the server like
  `online_characters`, and by migration `054-hunt-bots-lives`; not part of the
  world template; never read by the admin tool because nobody can log in as a
  hunter) holds name, nation, race, class, look, level, XP, gear seed, zone,
  area, last position and the next login. Dirty rows are written every
  `save_seconds` (180) in one transaction on the blocking worker (the `db`
  lock alone, briefly) and loaded at startup; an unusable row (bad values,
  repeated name, a name a character took since) is skipped with a warning and
  removed, and the squad is filled with new hunters. Hunter names are reserved
  against character creation and renames (`bots::reserve`). The server has no
  shutdown hook (`reko-serverd` only waits for ctrl-c), so the last saved state
  can be up to 3 minutes old after a restart; the hunters then re-enter at their
  saved level and position.
- Performance: searches over the 2 m grid are expensive in a debug build. A
  tick normally allows 20,000 search nodes. A long search (area to area or
  home from far away) may use up to 80,000 nodes even when only part of
  the budget remains. Expensive long searches are spaced several ticks apart.
  Disconnected terrain regions cost no search nodes. Party followers search at
  most 3,000 nodes. Release builds are several times faster. Two ignored tests
  measure it against the real world: `timing_probe_250_hunters_for_1200_ticks_against_the_real_world`
  (`PROBE_SEED`) and `long_simulated_run_reports_the_population` (`SIM_HOURS`,
  `SIM_PLAYERS=0` for drifting seeded hunters only, `PROBE_SEED`), which prints the
  head counts, level histogram, levels gained per hour, parties, logins and
  stuck hunters of a simulated run on an accelerated clock. Standing in
  combat, rest or death no longer counts as progress by itself. The probe
  tracks movement, successful hits, completed heals and levels. Counters
  count buffs per recipient on impact (including Wolf), completed HP and
  MP potions, starts of loot walks and timeouts of live pursuits.
- Not verifiable without a client: how the walks, rotations and staged skills
  look, corpse display and the respawn pop-in, and Moradon's gates (hunters
  cross them on the trusted waypoints).

## Parties

Use the client's party controls to invite by player name. Native0x2F supports
create/invite, explicit accept/reject, remove/leave, disband and leader promotion.
Maximum membership is eight. The leader may invite/kick/promote; a member may
leave. Leader departure or reducing a party to one member disbands it, following
supplied1453 `PartyHandler.cpp`. Parties and pending offers are runtime state.
Offers expire after60seconds as a bounded local consent policy.

Invitation requires the same zone. Opposite nations may party in Moradon or
Forgotten Temple; elsewhere nations must match. Unless members share a clan,
the invited level must be within two-thirds to1.5times the inviter's level or
within eight levels. HP/MP, level and class changes update the party roster.
Party chat routes only to members, including across zones.

Monster death aggregates each party's contributors once. The party's base XP/NP
is its damage share, rounded up. Supplied1453 `Npc::GetPartyRewardModifier` uses
monster level minus average party level: at least8/5/2 gives2.0/1.5/1.2times;
otherwise1.0. Unlike solo rewards, the party branch has no low-level-monster
penalty. XP then receives30percent per additional member; NP20percent. Each
member's share is proportional to their level divided by total party levels,
rounded up. Only living, loaded members within50m of the corpse receive rewards.
Out-of-range members remain in the source denominator and do not receive a share.
Source: `User.cpp::RecvUserExp`, `Npc.cpp`, Open-KO AI party XP handling.

The existing largest-contributor kill owner shares ordinary quest kill credit
with eligible nearby party members; each member's own active objectives remain
independent. Solo ownership and drop generation/rates are unchanged. Bundles
record their eligible party names at death, so joining afterward does not grant
access to that corpse. This is an explicit local ownership restriction.

Noah pickup splits coins by party levels using source integer truncation; only
living members inside the existing loot range receive their portions. All wallet
updates commit atomically before the corpse entry is consumed. Items rotate
through eligible members, skipping failed capacity/weight/life/range checks;
failed routing preserves the item. Native party loot results5/3 include a bundle
ID, unlike solo result1; result4 releases the looter when someone else receives
an item. Recipient inventory/coins refresh from SQLite before their next action.
Source: supplied1453 `User::ItemGet/GetItemRoutingUser`, original client006B2C30.
Loot rotation preserves the next recipient across leader promotion and member
removal, and clears on disband/new-party creation. It cannot inherit a previous
party's cursor. Regression coverage includes rotation, capacity/range/life
exclusions, atomic coin rollback, XP level weights and nearby quest credit.

Ordinary friendly/party buffs, heals, periodic restores and cures use the original
skill morals and table radii; see [skills and combat](skills-combat.md).
Caster payment and recipient saves are atomic, with party vitals refreshed after
commit. Resurrection remains unimplemented; core membership/rewards do not imply
every retail social feature.

#### Players in bot parties (`hunt_humans.rs`)

Seeded hunters and natural bots react to a few chat lines (not `cmd` commands;
the chat itself is delivered unchanged and the bots only listen afterwards).
Phrases are exact, ignoring case, spacing and a trailing `?`, `!` or `.`.

- All chat (range 50 m): `add`, `add pls`, `add plz`, `add please`, `add me`,
  `add party`, `add pt`, `pls add`, `plz add`, `pt`, `pt pls`, `pt plz`, `party`,
  `party pls`, `party plz`, `party please`. One answers: the nearest bot party
  in the player's zone that has a living member within 30 m at a level the
  party rule accepts (2/3 to 3/2 or within 8), and of the player's nation
  (either nation where the zone allows mixed parties, as for players: Moradon).
  With room (under 8 bots and players) its leader sends the native invite
  packet and the player accepts or declines as usual. When no such party is
  about as near (a party wins unless a solo bot is more than 15 m nearer), a
  **solo bot** (free, hunting, alive, same rules) invites instead and forms a
  new party with the player when accepted; the bot then stays and hunts with
  the player like any bot of a held party, and the party ends when the player
  leaves, goes away or disconnects, or the bot logs out or dies for good. A
  full party makes room for a real player (owner rule: players come first): a
  living non-leader bot of the player's class steps out for 30 s
  (`MAKE_ROOM_MS`), says `making room for you` and the party invites the
  player (the invitation expires with the reservation). The slot is kept in
  `Favours.rooms` (one per party; it counts as a taken slot in `humans_in`, so
  top-ups, merges and dissolving skip it) and the bot is barred from other
  parties (`Brain.room_until`, `party_cd`). `humans_rooms` ends it each tick:
  when the player joins the bot is released and carries on solo; on decline,
  timeout, disconnect, death, zone change or another party the bot takes its
  old place back if the party still exists with room; if the bot died, logged
  out or left for town, or the party is gone, it just continues solo. With no
  such bot (the leader never steps out) a bot says `party full` instead. With
  neither, and no hunting bot within hearing inside the level rule, the
  nearest hunting bot says `level too low` (or `level too high`). If the solo
  bot was seated in a bot party between the invitation and the accept, the
  player joins that party when it has room; a refused accept is logged. A
  player is answered once per 5 s and a party (or solo bot) once per 6 s.
  Repeated asks go round the candidates (nearest first): each ask invites from
  a party or solo bot that has not invited the player yet, and after the last
  one the round starts again (the list is forgotten after 10 minutes).
  Players already in a party, or invited, are ignored.
- Top-up: a bot party with room (bots and players under the party size, at
  most 8), also one held by players, recruits a free bot of the same kind
  (natural or seeded) and zone that hunts at its spot (near the leader for a
  held party, in its area otherwise) within the party level spread, one per
  party every 5 s by chance. The player's window gets the member through the
  usual window sync. Natural priests may join parties with players too. Bots
  of both nations party together only where the zone rules allow it
  (Moradon); a party of both nations ends when it leaves such a zone, and a
  player of the other nation is dropped from it.
- Party chat only (never from all chat): `sw pls` (one random rogue with Swift
  casts it), `444`, `44`, `tp`, `tp pls`, `tptp` (one random mage with the
  summon spell summons the player to itself; a mage without it says `no tp
  skill`), `buff ac`, `++ac`, `+++`, `buff pls` (the priest of the highest
  level, a random one among equals, casts its best HP buff, defence buff and
  resistance buff). Casts spend the bot's mana and take the spell's cast time;
  the effect is saved and shown like a friendly skill of a player. A dead,
  out-of-zone or out-of-range (the spell's range) player gets a short reply
  (`you are dead`, `too far`) instead. The bots do not walk closer.

A player in a bot party is kept in `Hub.bot_link` (`Link`), never in
`Hub.parties`: the hub only queues requests and the squad (`human_tick`)
validates and applies them. Accepting an invitation joins the party that sent
it, through a living inviter still in it (the invitation stores its party).
The player's party window shows the bots and the other players and is kept in
step every tick: a bot that leaves (supplies, logout) is removed, a bot that
returns or joins is added, and a new leader rebuilds the window as a real
party does. Party chat reaches the players of the party and the bots listen.
Players cannot invite or kick in a bot party. Leaving, a disconnect or a zone
change removes the player (and any summon still pending for it).

The friendly skills of a player in a bot party also reach its bots (owner
request, `friendly.rs`): a selected bot or, for the party-wide skills, every
living bot in the radius, by the same morals, ranges, costs and one-of-a-kind
rule as for players. The caster pays in its own transaction, `Link::aid` queues
the effect and the squad gives it on its next tick (`Brain::receive`): heals at
once and over time, the HP, armour, attack, speed and resistance buffs, and the
cures (disease: lasting damage; curse: stuns and slows). Counter Curse, Elysian
Web and the low Strength do nothing for a bot, and a dead bot is not
resurrected. The players of one bot party reach each other with party skills too.
Bots of other parties are never helped.

While a player is in the party and the zone, the bots guard its position.
They hunt ordinary monsters at most two levels above their own within 35 m of
the player, including low-level monsters outside their solo hunting list, and
the monsters their party's spot was chosen for whatever the level (Apostles by
bots of level 65, say), as they did before the player joined.
Targets within 18 m of the bot take priority over distant fights. Bots break
off when the target leaves the player's range and walk back when more than
25 m from the player. They never change area, visit town for
fun, or transfer on their own. Logouts (play budget, retirement, head count,
leaving the zone's level range) wait while a player is in the party, at most
1 hour per bot (a bot may overrun its budget by that); then one bot of the
party leaves per minute and the window is updated. Supply runs, a full bag and
quest turn-ins still take a bot out of the party. Death does not: the bot
respawns, stays in the party and walks back to the spot. The two-deaths spot
ban never moves a bot of a party with a player (area changes are skipped while
a player holds the party). The login director never picks such a bot for an
eviction. A bot that must go to town
(supplies, a quest) leaves the party and rejoins within 20 minutes of being
back (also when it was out when the player joined); a party whose bots all
left ends. A player that neither moves nor acts for 10 minutes is removed
from the party (with a notice) so the bots are free again. When the last
player goes, the normal area rules resume.

Experience, quest kills and loot treat the bot party exactly like a real
party with the same number of players. The party formula is the real one: every
member (players and bots alike) counts in the member count and the level sum
wherever it stands, and only members within 50 m of the kill, alive and
loaded, receive a share; a player gets its share without hitting as long as
someone in the party did, bots included (`Hub::death_with_bots`). When only
bots hit, the players of the top hitter's party in range get the quest kill,
as a real party's members near the top hitter do. The party counts as one
candidate with its players' and its bots' damage together: a solo outsider
that did less never gets the box, and a hunter outside the party needs more
than the whole party to take the loot. A box belongs to all players of the
party. Each item goes to the next member in a rotation over players and bots
(`Link.rotation`): a player gets it in its bag (the others see the notice), a
bot takes it (a natural bot puts it in its bag through the natural loot
queue; a seeded bot only shows the pickup). Coins are split by level over every
member (the level sum includes all bots and players, like a real party's);
each player in range is paid through the usual wallet transaction, a natural
bot in range is credited by name (`Hub.nat_coins`, applied by the squad also
to a bot that logged out meanwhile) and a seeded bot's share is dropped.
Bots always autoloot: every bot counts as a party member with `cmd autoloot`
on. Within a tick of the drop (`Book::collect_bot_party_boxes`, every hunter
tick) the whole box of a party with bots is distributed with no click: one
player of the party in autoloot reach (60 m) opens it, the coins are split by
level over every member in reach (a natural bot is paid by name, a seeded
bot's share is dropped) and each item goes to the next member of the rotation,
players and bots alike (the same `bot_party_pickup` routing as a click), with
no walk to the box. A bot is eligible while alive, out of events and within the
reach; a player whose bag is full is skipped as for a click, what nobody can
take stays and is retried, and a party with a player in a trade waits. A box
of a player without bots keeps the usual rules (a click, or the player's own
`cmd autoloot`). Boxes are only made for parties with a player: a kill taken
by a hunter (natural, seeded, bot-only party or solo bot) has no box at all,
its loot and coins go to the bots at once (`Mob::hunter_won_loot`, the natural
loot queue).

A player is inactive when its position and its last action did not change for
10 minutes. Only real actions stamp `Session.last_action` (attack, chat,
opening or looting a box, magic and potions), not the view, rotation and
keep-alive requests the client sends on its own, so a player that only casts
or heals stays in the party and an idle one is released.

Favours (party chat) and invitations have separate rate limits (4 s and
5 s), so one never blocks the other.

### Spot claims (`hunt_claims.rs`)

Owner rule: a real player who comes to grind a hunting spot gets it, alone or
with a party. A claim needs real fighting by a player who is alive and in or
within 25 m of the spot: within 60 s the group damages three monster lives of
the spot (a respawned monster is a new life), or two lives with the hits spread
over at least 20 s. One monster, however long the fight, or a quick pass claims
nothing. The group is the player party, or the bot party the player is in; in a
bot party the bots' damage counts for its players, so a player who only heals
claims too, unless that player has not moved or acted for 2 minutes. Damage-over-time ticks count. Bots without a real player in their
party never claim, and a player alone who only stands or buffs claims nothing.
Neighbouring spots overlap, so one hit counts only for the spot the monster
stands deepest in. The claim lasts 3
minutes past the group's last hit there, or ends after 60 s with every claimant
offline or out of the zone. Claims are never saved.

While a spot is claimed no bot chooses it (spot choice, fallbacks, logins,
party gathering and merging) and no bot starts a monster inside it; bots still
defend themselves. A bot party with a real player in it is never moved. Every
other bot group at the spot, seeded or natural, waits 4 to 20 s, finishes the
monsters it fights (at most 45 s more), says `spot is yours` once from the spot
and leaves for another by the ordinary area change. A group still on its way
there turns away at once, without a word. Two cases can still put a bot on a
claimed spot (it is then moved off like any other): a seeded hunter arriving
from Moradon with no other area, and an admin summon. A party with an unanswered invitation
or a kept slot for a player waits for the answer, so asking it for a party
still works. With no other spot (or only ones above its level) a group stays in
town and looks again every minute; in Eslant, whose zone entry has no shop, it
trades nothing while it waits.

### Party board (party finder)

Native `0x4F` (`party_board.rs`), decoded from the 1453 client's board window
(handler `00540680`, state change `006B3180`); the supplied private server's
board layout differs (22 records, extra header) and is not used.

Client requests `[4F, sub, ...]`: `1` register as an individual (`u8 length`,
message, max 40 bytes); `2` cancel; `4`/`5` leader posts or updates the party's
wanted message (`i32`, `u16 length`, message; both treated as upsert, the `i32`
is ignored); `6` remove my entry; `0B` list (`u16 page`, `u8 type` 0/2/3, `u8
zone` from the zone combo, `u8 level band` 0..8 = 1~10..71~80); `8` invite a
listed player (`u16 length`, name); `0A` accept / `09` decline a board invite
(`u16 length`, inviter name). Replies are `[4F, sub, 1|0]`; the client ignores
`0`. The list reply is `[4F, 0B, 1]`, twelve records, `i16 page`, `i16 total`;
a record is `u16 len, name, u32 class, u8 level, u8 type (2 individual, 3
leader), u8 len, message, u8 zone, u8 party size, u8 nation`, empty slots are 12
zero bytes. A board invite reaches the invitee as `[4F, 8, 1, u16 len, name, u8
level, u16 class]` (dialog with ID/level/job) and reuses the ordinary party
create/invite rules, so failures use the `0x2F 3` codes.

Seekers are announced with `0x29` type 2 (`1` clear, `2` seeking; the client
shows "Seeking Party: Level x ~ y" over the head and tracks its own flag). New
viewers receive it when the seeker enters their region. Listings are runtime
only and are removed on joining a party as a member, disband, disconnect and
zone/room change; promotion moves a leader's listing. Visibility: same nation
(any nation in Moradon/Forgotten Temple), the party level rule, no hidden GMs;
the requester's own entry is always listed (the client looks for it).
Unverified: whether `4` and `5` differ in the retail server (e.g. update vs
register), and the exact meaning of the leading `i32`. The client's "Auto Entry"
button is client-side (it only uses list and invite requests).

Block/Allow party requests (`/Block_Party`, `/Allow_Party`) are purely
client-side in the native client: the commands only flip a local flag and print
a message, no packet is sent. While blocked, the client answers an incoming
`0x2F 2` invite itself with the ordinary refusal `2F 02 00` (and prints "Has
blocked party requests"), so the inviter gets the usual `2F 03 FFFF` reply and
no server state or persistence is needed (known 1453 server has none either).
The flag is not consulted for party board invites (`4F 8`).

Member poison/curse: when a member's periodic damage status changes (and on
joining) members receive native `0x2F 9` `[id, kind 1|2, on]`. Party member
minimap positions and 0x2F HP/level/class are already covered; no further
status packets were found in the native parser (subs 2..9 only).

## Clans

Create a clan through the Inn Host's **Create clan** option in your own home
castle. Imported locations include Galid at368,1688 in Luferson and Lined at
1688,370 in El Morad. Requirements follow supplied1453
`KnightsManager::CreateKnights` and `GameDefine.h`: level20,500000Noah, no existing
membership, unique name up to20bytes. Creation is restricted to the character's
own nation home zone. The fee and clan/chief records commit in one transaction.

SQLite `clans` and `clan_members` persist membership independently of online
sessions. A database trigger and invitation checks enforce matching nations.
A character belongs to at most one clan; a partial unique index permits one
chief. Clan IDs follow source nation ranges: Karus1..14999, El Morad15001..30000.
Maximum membership is36. Invitations require a nearby living same-nation player,
explicit consent and a chief/vice-chief whose current membership is revalidated.
Invite offers expire after60seconds; forged, stale and replayed consents fail.

Native0x3C supports creation, invitations/acceptance, leave, kick (including offline
members), disband, admit/reject, punishment, chief handover, vice-chief/officer
roles and member roster. Vice-chief appointments are limited to three. Changes
are loaded into MYINFO on login and into online appearance/chat routing. Clan chat
is restricted to matching membership across zones. Ordinary members cannot change
roles or disband; leader withdrawal disbands the clan as in the source.

Clan grade follows the sum of members' current national points plus the clan
fund (owner rule, see Clan NP fund below):77000/144000/
360000/720000 for grades4/3/2/1. These are supplied1453 GameServerDlg defaults;
GetKnightsGrade does not divide the sum by36. Open-KO1298 EbenezerApp instead
divides by24 and uses2000/5000/10000/20000; those older thresholds are not
applied here. Its KnightsManager corroborates promoted-clan/cape serialization.

## Knight promotion and capes

At the nation's knight clerk, choose **I want to earn knight privileges**.
The original4150/4250 clerk menu remains in use; its mission option enters a
server-owned dialog using original1453 talks4165/4168/4172 and4265/4268/4272.
The supplementary2086 intermediate talks6382/6421 are absent from1453 and must
not be sent. They previously caused a native client crash. Other clerk services
retain their existing handling; specialist ranking rewards remain incomplete.

Only the current chief of a training clan of Grade3 or better may start the
trial. Acceptance saves the chief and living online clan members on mainland
zones below30 into zone54 at150,150, then sends the native loading handshake.
All positions commit together before transfer notifications. Solo chiefs may
enter. Reentry repeats eligibility checks. These are shared source populations,
not isolated instances; no extra horse or immediate respawn is manufactured.

Caitharos2690 uses the imported ordinary loot rule for Key of Honor910045000.
For a clan's kill in zone54, its bundle belongs to the online chief rather than
the party's item rotation: original talk4168 explicitly requires personal pickup.
The existing bag capacity, range and replay checks apply. The nearby Judge13010
offers return to the nation's imported home-town start. Judge's supplementary
2086 return to newer Moradon21/817,451 is deliberately not copied.

Back at the knight clerk, choose **I brought what you asked for** and confirm.
The current chief, grade and training status are revalidated from SQLite.
One key,10000000Noah and rank2/default cape0 commit in one transaction.
Failure rolls everything back; a repeated claim cannot consume more resources.
Grade remains based on national points; promotion changes clan type, not NP.
SQLite clan_progress persists rank/cape and cascades on clan deletion.

Promoted chiefs can use type25 cape merchants such as Habice. Prices and grade
requirements come from original Cloak.tbl; cape99 is unavailable. Native70
success/error and3C24 clan updates follow supplied1453 NPCHandler and
Knights::SendUpdate, corroborated by Open-KO KnightsManager. Purchases require
a nearby cape merchant, current leadership, sufficient coins and grade; the
wallet and cape commit together. Selecting the current cape costs nothing.
MYINFO and player presence include the saved cape after reconnecting.
Native006A0188 stores the pre-name byte as clan type;006A02D4/006A02FA
read grade/ranking after the name and006A03C8 passes them to KnightsInfoSet.
The previous MYINFO grade/type labels were reversed. They now match original
native consumption and supplied1453 User::SendMyInfo; player IN has no type byte.

## Clan emblems

Promoted clan chiefs can register an emblem through the native clan symbol
window in their own homeland. `3C 19` replies with a 16-bit result (1 success,
11 not a promoted chief, 12 wrong zone) and, on success, the current 16-bit
version. `3C 1A size:u16 texture` registers for 5,000,000 Noah. The texture is
the client's serialized 32x32 A1R5G5B5 NTF3/NTF4 data, not the input BMP; the
server checks dimensions, format, mip flag, exact header/pixel length and the
2400-byte maximum before any debit. NTF4 has eight extra header bytes. Upload
replies have 16-bit result and version fields (13 bad data/version exhaustion,
14 insufficient Noah, 0 database failure). Versions stay in 1..32767 because
the native client reads them as signed. No client modification is required.

`clan_marks` (migration `034-clan-marks`) stores one texture/version per clan and
cascades on disband. `clan_mark_versions` retains only the highest version for
each clan ID after disband, so a recreated clan never reuses a native disk-cache
key. Its editor query starts at that watermark; presence stays version 0 until
an emblem is registered. The wallet debit, texture and version commit in one
transaction. An exact repeat of the current upload returns the existing version
without another charge; a new upload, including changed filename metadata, is a
new purchase. Cached client/session values never authorize a payment. The mark
version is sent in MYINFO and player IN after clan grade/ranking. New textures
reach loaded clan members and visible observers of any online member, including
members in another region; ordinary session refresh reloads the version.

`3C 23 clan:u16` returns `3C 23 1:u16 nation:u16 clan:u16 version:u16 size:u16
texture` for registered promoted clans. `3C 25 bytes:u16 sid:u16*` uses a list
**byte length**, unlike the known server's count field (native sender 005B9BC0).
It relays only the requester's own clan emblem to loaded visible players in the
same region/room; IDs are deduplicated, at most 100 processed and relays limited
to once per second. Registration also publishes updates server-side, so a
client cannot force delivery across unrelated zones or hidden GM boundaries.
The native editor senders/receivers are 005B94F0..005B97A0; texture cache receiver
006C6C90, reader 0044FF40 and writer 00450BC0 establish these widths and formats.

## Clan alliances and rankings

Alliances (`clan_alliance.rs`) follow the native client's `0x3C` subcodes. An
alliance is its main clan (alliance id = main clan id) plus up to three more
clans; tables `clan_alliances`/`clan_alliance_members` cascade on clan deletion.
Client to server: `1C [target:u16]` create, `1E [target:u16]` invite, `1D
[accept:u8]` answer (the client sends no inviter id; the server keeps a
60-second pending invite per invitee), `1F` leave, `20 [clan:u16]` expel, `22
[x:u8]` list; 0x21 is never sent. Only a promoted clan's chief creates or
invites; the target must be a same-nation chief of an unallied clan outside
Delos, arena, war, Border Defence and Chaos zones; a leaving main chief or a
disbanding main clan dissolves the alliance. No fee exists in the known server.
Server replies: `1C 01 clan:u16` (or `1C 00`), `1D 01 len:u8 name` to the invitee,
`1E/1F/20 01 alliance:u16 clan:u16 cape:u16` to every online member of the
affected clans, `22 count:u8 (clan:u16 len:u8 name 01)*`, and failures as
`02 code` (2 absent, 3 dead, 4 nation/zone, 5 not a chief, 6 not authorised, 8
full). Members wear the main clan's cape (only the main chief buys capes; cape
`0x24` updates go to all allied clans); RE-KO restores a leaving clan's own cape
where the known server sends -1. MYINFO and player IN carry the alliance id
after the fame byte. The alliance notices (texts 164-166) are chat type 15.
Allied clans are not hostile in the Castle Siege battle (known `CheckAlliance`);
the known server uses the owner clan only for Delos placement, so alliance
members are not owner allies. The per-viewer artifact nation stays open.

Clan ranking (`clan_ranking.rs`): points are the members' total NP plus the
clan fund (owner rule); each nation's
top five clans get ranking symbol 1..5 (the known server ranks both nations in
one list; per-nation is an owner choice). It is carried in MYINFO/player IN after
the grade, stored in `clan_ranks`, recomputed on the NP rank cadence and pushed
as `0C count:u16 (clan:u16 grade:u8 ranking:u8)*`. The member-join broadcast
`02` now carries the native `type, alliance, cape, mark version` fields. The
native client has no clan NP donation UI or packet (no `0x3B..0x40` traffic), so
donation is done with chat commands (next section).

## Clan NP fund (`clan_fund.rs`)

Known 1453 server behavior: a member of a promoted clan whose point method is
"auto" (the default) loses part of every NP gain to the clan fund, by current
member count (up to 5: 1, 10: 2, 15: 3, 20: 4, 25: 5, 30: 6, more: 7; never more
than the gain). The member's donated total grows by the same amount; monthly NP
is not reduced; losses contribute nothing. A donor must keep at least 1000 NP.
A member who leaves or is removed gets 30% of their donated total back (integer,
limited to what fits under the NP cap; the fund keeps the rest) and the fund
loses that amount; disbanding refunds every member the same way (online or
offline) and deletes the fund and records.

Owner rules and RE-KO choices:
- Only Knights clans (`clan_progress.rank` 2) take part; the client knows no
  other promoted grade. Training clans neither contribute nor donate.
- The contribution applies to every NP gain path: monster kills (`State::gain`),
  quest/exchange/Lua rewards and event rewards (same `State`), and PvP kill
  credit (`pvp::credit_kill_in`, including party shares). Operator-tool edits
  and monthly stipend/reset are not gains.
- The native loyalty packet is unchanged (`2A 01 loyalty monthly`); the client
  shows the reduced total.
- Commands (see [player commands](../player_commands.md)): `cmd donate <NP>`,
  `cmd donations` (fund, method, donated totals, top 10) and the chief-only
  `cmd clancontribution on|off`.
- Grade and ranking use members' NP plus the fund, so donating never lowers the
  clan; `cmd donate` re-ranks at once, otherwise the NP rank cadence applies.
- The fund is only stored. Deleting a character removes its donation record
  without a refund (the fund keeps the NP). Tables: `clan_funds`, `clan_donations`
  (migration `029-clan-fund`, player data, not in the world template).

Clan list page, bank and battles, checked against the native dispatcher
(`006B8580`; the `3C` subcode table is bytes at `006B8D80`):
- Clan list page: the join-clan UI (`btn_up/btn_down`, `List_Knights`) sends
  `3C 0C [page:u16]`, but subcode `0C` is routed only to the ranking parser
  `006BCE90`. No parser for a page reply exists, and the public Open-KO client
  (`CUIKnightsOperation::MsgRecv_KnightsList`, `Open`) never calls either, so the
  UI is unreachable. The known server's page reply would also be misparsed as
  a ranking packet. Not implemented. The `3E` id/name cache feed is parsed
  but nothing displays it, so it is not sent.
- Clan bank: subcode `0F` has no sender and no dispatcher case (default), and
  there are no bank texts or UI. Not implemented.
- Clan battles (`clan_war.rs`): the client supports them (texts 6900..6915,
  `/Clan_War` on a clicked chief, `/Surrender`). Client to server: `13
  [target:u16]`, `14 [answer:u8][challenger:u16]`, `15`. Server to client: `13 01
  challenger:u16 clan:u16 name` (box), `13 kind` (2 offline, 3 dead, 4 nation,
  5 not chief, 6 declined, 7 no clan, 8 zone, 9 in progress, 16 not in
  progress), `16 enemy:i16` (battle begun, enemy stored), `17 02` (clear), `17
  flag wins:i16 losses:i16 name` (flag 1 enemy surrendered, 3 we surrendered).
  `18` (result record) is unused. No known 1453/Open-KO server handles these
  subcodes (only a commented remark: suspended in war zones and Moradon), so
  rules are RE-KO's: both are chiefs of different unallied clans of one nation in
  a field PvP zone (not war/arena/event/Moradon), 60-second challenge, one battle
  per clan, ended by surrender or disbanding, in memory only. Members are hostile
  to each other in such zones (`pvp::is_hostile`), no NP changes. Wins/losses
  persist in `clan_war_records`. A once-a-second pass resends the enemy after
  login, zone change or clan change. Wars and the `/Clan_War` commands are client
  commands, not server chat commands.

## National point rank symbols and knight stipends

Known 1453 server behavior ranks each nation's ordinary players (staff
excluded) by total NP and by monthly NP and reloads the tables every 15
minutes. MYINFO sends `authority, totalRank, monthlyRank` (native stores at
player `+0x931/+0x932`); player IN ends the fixed block with `beginner, king,
totalRank, monthlyRank` before equipment (`+0x860/+0x861` on other players).
`-1` (`0xFF`) means unranked; `0` would suppress the other symbol. There is no
rank update packet: a player's own bytes load at login.

Native drawing (`005B6EC0`, `005B6EF0` above names, `005B7170` in the
character panel) needs one rank in 1..100 and picks the lower number, ties to
total NP. Name symbols: total ranks 1, 2-4, 5-10, 11-40, 41-100 use
`symbol_us` groups 20..24, monthly ranks groups 30..34. The panel uses tiers 1,
2-4, 5-9, 10-25, 26-50, 51-100 (groups 20..25 and 30..35).

RE-KO (`np_ranks.rs`) keeps the top 100 per nation and type in
`character_np_ranks`. It skips admins and players with zero points of that
type, and breaks ties by character name. It refreshes at startup and every
five minutes. Owner rule: a top-100 total rank always wins, so the monthly
byte is then sent as `0xFF`. Ranks load at character selection, so a changed
symbol appears after the next login.

Monthly NP resets once per server-local calendar month. The month is
persisted in `world_np_monthly_reset`, and the first run on a save only
records it. The reset and rank refresh share one transaction. Online players
then get updated hub copies, a progress reload and the `2A 01` loyalty
packet, as 1453 `ResetLoyaltyMonthly` does.

The Knight Clerks (Delaga 21610 in Luferson Castle, Charel 11610 in El Morad
Castle) pay a stipend from the scripts' `RequestReward` (total rank, menu 4156)
and `RequestPersonalRankReward` (monthly rank, menu 4155) bindings: rank 1
1,000,000 Noah, 2-4 700,000, 5-10 500,000, 11-40 300,000, 41-100 200,000. Each
kind can be claimed again once more than 1440 minutes have passed
(`character_np_stipends`), independent of the symbol precedence. The claim and
coins commit with the script; a full purse refuses the claim.

Natural bots follow the same rules (owner request, `bot_points.rs`). They start with 300
NP, win the kill NP of Ardream, Ronark Land and the Border Defence War for bots and
players they kill (`pvp::party_share` in a party, `Squad::share_points`), lose it when an
enemy kills them, and give none at zero. A player in a bots' party shares its own and the
bots' kills the same way. The war's NP prize counts too. Bots compete in both rank tables
(by total only above 300, or the untouched bots would fill it by name), carry the
symbols, count with their own points in the clan ranking and take the Knight Clerk's
stipend on a visit to their castle town. Points are kept in `Hub::bot_points` and written
to the runtime table `natural_bot_points` within about 15 seconds. A bot's clan
takes no share for its fund.

## PvP and Clan-vs-Clan Arena challenges

Right-clicking a player and choosing **Combat** sends native `WIZ_CHALLENGE`
(`0x75`, subcodes 1..13, verified at `0x006C89FB..0x006C9840` and supplied 1453
`GameServer/ArenaHandler.cpp`). Request/sent packets use a u8-length character
name (`SByte`). Both 1v1 PvP (`1..5`) and Clan-vs-Clan (`6..10`, requiring two
different clan leaders) are handled:

- Rejects dead, loading, in-party, trading, merchanting, already-challenged or
  already-in-Arena players, and forbids war/nation-PvP/Delos zones with
  `CHALLENGE_ZONE_ERROR` (`12`). Pending requests expire after 60s and cancel on
  disconnect or zone change.
- Accepting PvP commits both players atomically to Zone 48 (`ZONE_ARENA`) at
  1453 coordinates `(135, 115)` and `(120, 115)`. The accepting client loads
  first. The challenger follows after the acceptor finishes loading or
  disconnects, with a five-second fallback. This separates the Arena asset
  loads when two clients share an installation. Accepting Clan-vs-Clan commits
  all eligible online same-zone members of both clans atomically to
  `(128, 125)` and `(135, 120)`.
- Inside Zone 48, the center lobby around Judge (`13010`) uses 1453
  `Unit.cpp::isInSafetyArea` bounds, and Judge returns players to Moradon's
  imported 1453 start position. Pit damage follows
  [PvP combat](skills-combat.md#pvp-combat-and-4-class-skill-behavior).
- Results: known 1453 server behavior has no duel/clan-challenge result state,
  winner packet, win/loss record or leave penalty (leaving or disconnecting just
  ends the session; the native client has no result display either), so none is
  implemented. An Arena kill only shows the coordinate death notice: no NP gain
  or loss, no experience loss, no rival/anger/gold change and no opposite-nation
  quest credit. `pvp::kill_np` returns none for Zone 48 and a test covers it, so
  duels cannot be farmed; Arena deaths are not counted as war casualties unless
  a war gate covers the zone.

On a shared client installation, the initial Combat invite and its acknowledgement
both open a native message box through `0075CDF0`. The server delivers the
recipient's invite first and flushes the sender's acknowledgement 150 ms later
to separate those loads. Accept, reject and cancel keep immediate dispatch.
