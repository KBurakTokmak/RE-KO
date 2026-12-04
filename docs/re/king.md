# King system

Native client `WIZ_KING` (0x78) with its own dialogs and `/RoyalOrder`,
`/Prize`, `/ExperiencePoint`, `/DropRate`, `/Rain`, `/Snow`, `/Clear` commands
(client texts 11300-11416 and 9400-9406). Layouts below were read from the
native handlers and match the known 1453 server; code is `king.rs`, state
`king.sql` (SQLite, created at runtime). Result codes are `i16` LE.

## Entry points

- Election Official (NPC type 79): click sends `78 05 <u8 len, king name>`.
- Grand Chamberlain (NPC type 80): `78 03 01 <i16 1 king/2 other> <u32 tax pool> <u32 treasury>`.
- Requests that change state need the matching NPC within 100 units; events are chat commands and need none.

## Election (`78 01 ...`)

| Request | Reply |
| --- | --- |
| `01` schedule | `78 01 01 01 month day hour minute` |
| `02 <len,name>` nominate | `78 01 02 code`: 1 ok, -1 unknown character, -2 not nomination time, -3 not an unused senator, -4 other nation, -5 already nominated or resigned |
| `03 01 <u16 len,text>` write plan | `78 01 03 01 code`: 1, -1 closed, -2 empty or over 480 bytes, -3 not a candidate |
| `03 02 01` list / `03 02 02 <len,name>` plan | `... 02 01 1 <u8 n,(u8 len,name)*>`; `... 02 02 1 <u16 len,text>` or -1 not candidate, -2 no plan |
| `03 05` board available | `78 01 03 05 1` or -1 |
| `04 01` ballot / `04 02 <len,name>` vote | list `1 <u8 n,(name,clan)*>`; vote 1 ok, -1 not election time, -2 not a candidate, -3 already voted, -4 under level 20 |
| `05` resign | `78 01 05 code`: 1, -2 not nomination time, -3 not a candidate |

The native board detail parser reads only the plan text (the known server also
sends the name first, which would shift the parse; RE-KO follows the client).

Cycle per nation (owner schedule in `king_schedule`: `enabled`, `day` 1-28,
`hour`, `minute`; defaults day 8 00:00, as in 1453; editable, live):
nomination from 25 h to 1 h before the election time T, pre-election gap 1 h,
election T to T+24 h (client text: until the same time next day), then the
count. Senators (who may nominate once each) are the chiefs of the 10 best
clans of the nation by clan points at nomination start. Any same-nation
character can be nominated. One vote per account (`king_ballots`), level 20, at the Election Official.
Most votes wins, ties go to the earlier nomination; no vote means the sitting
king stays. Announcements: nomination, close, election, result (1453 texts).
The 1453 timeline constants are inconsistent with its own client texts, so the
client texts were followed. Overdue phases after downtime are stepped through
at once without announcements. Reminder announcements every 30 minutes are not sent.

## King tax and treasury (`78 03 ...`)

King only (others get -1). `03` rate lookup -> `1 <u8 rate>`; `04 <rate 0-10>` set
-> `78 03 04 1 rate nation` to the king and nation players in their homeland
(the client stores rate+10 as the zone tariff); `02` collect -> `1 <u32 balance>
<u32 collected>`; `05` tribute -> always 0 (no source); `07` scepter: -1 when a scepter is
already carried, -2 without a free bag slot (RE-KO also when it would be
overweight), else one scepter (item 910074311, "King's Sceptor" in the client
item table) is added to the bag and the bag is refreshed, then `1`. The known
server calls its give routine twice, a duplicate-item bug, so one is given.
Only the bag is checked, and nothing removes the scepter when a crown is lost
(the known server does not either). Equipping it needs rank 1 (item rank requirement), which only the
current king has; an ex-king keeps the item but cannot equip it. Both homelands have a Grand Chamberlain
(El Morad "Laisa", Karus "Rina") and an Election Official, as in the native
NPC table; the Karus pair stands in Luferson Castle.

The rate is the surcharge percent on shop purchases in the nation homeland
zone (raw zone tariff 10+rate, default 0 = neutral). It rides the existing
`castle_tax` hooks: the surcharge is credited in the buyer's transaction to
the tax pool and the treasury (1453). Deliberate rule: collecting pays at most what the treasury still holds and
lowers both pools by it, so spent tax cannot be withdrawn again (1453 leaves the treasury, which doubles money).
The treasury has no other income; operators can `op king fund`.

## King events (`78 04 ...`, king only, -1 otherwise)

`01 <1-3>` Noah event (50M x n), `02 <10|30|50>` experience event (30M x n):
30 minutes, +percent to monster experience and Noah pickups of that nation;
`03 <u32 coins><len,name>` prize from the treasury to an online same-nation
player (-2 invalid: amount 0, short packet, unknown, offline or other-nation
name; -3 wallet cap, -4 treasury short; the known server ignores amount 0
silently, RE-KO answers -2 so the client always reacts). Native syntax from the
client help text: `/Prize <User ID> <Amount of Coins>` (name first, then
coins; a bare `/Prize 5` sends amount 0 and name "5"); `05 <1 clear|2 rain|3
snow><1-100>` costs 100,000 and sets the shared sky until the next hourly roll
(1453: 5 minutes; no clear-day rule); `06 <len,text>` royal order to the
nation (`78 04 06 1 <len,text>`). Shortage is -3 (-4 for prize); the client has a "not enough coins in the National Treasury" text, the exact code-to-text mapping is an in-game check. The
fugitive event (04) has no known behavior and is ignored.

## Not implemented / unreachable

- Impeachment: request and election are empty in the known server. The two
  UI-open requests (`78 02 08/09`) answer -1, so the client shows "not
  available"; nothing else is offered. Simplest consistent rule.
- Nation introduction (`78 06`) has no known server behavior.
- King mark: the native MYINFO parser reads the rank byte right after the hair
  byte (before title and level) into the same player rank field that user-in
  fills; rank 1 is the king mark (known server sets 1 for the king). MYINFO
  sets it at world entry, so a king crowned while online gets the mark on
  their own character at the next entry (viewers see it at once via user-in).
- War levers stay open to any player of their nation (owner decision
  2026-12-04); known 1453 limits them to captains and the king. Hook if that
  changes: `social`'s `kings` names / `king::is_king`.
