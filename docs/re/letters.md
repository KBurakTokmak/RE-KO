# Letters (mailbox)

Native 1453 client: the mailbox UI (letter icon, key L) sends `WIZ_SHOPPING_MALL (0x6A)`
as `[0x6A, category, sub, ...]`. The client sends every request twice, with category 5
and with category 6, and keeps its replies apart by category. Known 1453 server
behavior only answers category 6 (category 5 is the unused store-process slot), so the
server ignores category 5 and replies `[0x6A, 6, sub, ...]`. The client asks for the
unread count once at game start (the login notification); the server pushes the same
`[0x6A, 6, 1, count]` to an online recipient when a letter arrives.

| Sub | Request after `[0x6A,6,sub]` | Reply after `[0x6A,6,sub]` |
| --- | --- | --- |
| 1 unread | none | `count:u8` |
| 2 / 3 list new / read | none | `1, n:u8`, then per letter `id:u32, status:u8, subject:str, sender:str, type:u8`, if type 2 `item:u32, count:u16, coins:u32`, then `date:u32 (yyyymmdd), days:u8` |
| 4 take | `id:u32` | `result:i8` |
| 5 read | `id:u32` | `1, id:u32, text:str` or `0` |
| 6 send | `to:str, subject:str, type:u8 (1 text, 2 attachment), [item:u32, bag slot:u8, coins:u32], text:str` | `result:i8` |
| 7 delete | `n:u8 (max 5), id:u32 * n` | `n, id:u32 * n` (echo), or `-3` for n > 5 |

`str` is an 8-bit length plus bytes. Send results (client messages): 1 sent, -1 failed
(unknown recipient, bad field, dead, trading or running a stall), -2 recipient mailbox
full, -3 no postage, -4 not enough Noah for the attachment, -5 more than 100 million
Noah, -6 to yourself, -32 untradeable item.

Rules (known 1453 server behavior unless noted): postage 5000 Noah, 10000 with an
item (the known 1453 server charges only 1000 for a type-1 letter; open question
in the [backlog](../design/1453-feature-backlog.md#open-differences-from-known-1453-server-behavior)); subject 1..31, text 1..128, recipient name up to 20 characters, case-insensitive,
any existing character; at most 12 new and 20 read letters listed. A letter with an
attachment stays "new" when read until the attachment is taken. Native client text:
an unread letter returns to its sender after a week and is destroyed with its
attachment a week later; the server applies this lazily on every mailbox request.
Deliberate choices: a mailbox holds at most 10 unread letters (native text), the whole
stack in the chosen bag slot is attached (the native client has no count picker), a claimed attachment is listed as a plain
letter, a repeated take is refused, and delete is allowed for any own letter.

Persistence: `character_letters` (created by server start and by migration 023).
Sending removes the item and Noah and inserts the letter in one SQLite transaction;
taking adds the item/Noah and marks the letter claimed in one transaction after bag
slot, stack, weight and Noah-limit checks. Owner rule (known 1453 behavior refuses the
whole stack when it does not fit): when the stack does not fully fit, as many units as
slots, the stack cap and the weight limit allow are taken, the letter keeps the rest
(updated count, still new; the Noah is paid with the first take) and the server pushes
a fresh new-letters list after the reply; only when not even one unit fits is the take
refused. A non-stacking item is never split. Overweight is never allowed. Whether the native client re-reads the pushed
list is an in-game check. Recipient deletion removes the mailbox;
sender deletion clears the return address; rename updates the sender name.
Only the acting player's own save and session change, so nothing needs the remote
refresh flags. Sealed items cannot be attached ([sealing](world-services.md#item-sealing-0x5b-08)). Not covered: premium 20-letter mailbox, rented items.
