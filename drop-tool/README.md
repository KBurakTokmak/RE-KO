# RE-KO drop tool

A local, read-only web tool for the loot rules of a save: what a monster drops and with which
chance, which monsters drop an item, and CSV/PDF exports. It is separate from the
[admin tool](../admin-tool/README.md) and never writes to the save (it opens it read-only,
so it is safe while the server runs).

## Start

Double-click `drop-tool/Start-DropTool.cmd` (or run `drop-tool\Start-DropTool.ps1`). The starter
finds the client folder (`REKO_GAME_DIR`, then `local-data/client-dir.txt`, else it asks once; the
item names come from its `Data` folder), installs Rust and the MSVC build tools if missing (same
logic as the admin starter), builds `reko-drops` and opens the browser. The repository's `reko.db`
is loaded by default; pick or type another save in the page, or pass `-Db <path>`. Other options:
`-Port <n>`, `-NoBrowser`, `-SkipBuild`. The tool listens on `127.0.0.1` only.

## Using it

- **Monsters**: search by name (case, spaces and punctuation ignored; a prototype id works too),
  filter by zone, level range and "spawned in the world only" (default on; unspawned prototypes
  are loot-table variants the world never places). Selecting a monster lists its drops sorted by
  chance (toggle to reverse) with the chance, "1 in N" and the slot or item group that gives it.
- **Items**: search the in-game item name (`elf metal`, `Kekuri`; "(+1)" style variants are folded
  into one entry) and see every monster that drops it, highest chance first, with the same monster
  filters plus a minimum chance. Click a row to jump to the monster.
- **Export** (monster view): "Current filter" CSV/PDF exports exactly the monsters in the list
  (filter to `kecoon` and only Kecoons are exported); "All monsters" ignores the filters. The
  item view exports its table as CSV.
  - CSV: `Monster, Prototype, Level, Spawned, Zones, Coins, Item 1, Chance 1 (%), Item 2, ...`
    (UTF-8 with a byte order mark so spreadsheets read it), drops sorted high to low.
  - PDF: landscape A4, text only, built-in Helvetica, nothing embedded. All monsters take about
    0.7 MB; a filtered list a few KB.

## What the numbers mean

They follow the server's loot code exactly (`loot.rs`, `loot_generation.rs`):

- Every slot of a monster's drop table rolls independently once per kill. A slot with table
  value `c` fires with probability `c / 10000`; item 0 or `c = 0` drops nothing.
- Slots 0 and 1 with an item number of 100 or more name an item group of exactly 30 items; one is
  picked uniformly (each `1/30`, duplicates in the group count twice). Other slots give the item.
  Only items that exist in the client's item tables are given; others have no chance here either.
  Slots 2 and up that give arrows give a stack of 20 (shown as `x20`).
- If an item can come from several slots, the chance shown is the probability of at least one
  copy per kill: `1 - product(1 - p)` over the slots; the source column lists each slot's share.
- Coins are separate: a kill gives 70 to 100 percent of the table's coin amount (shown as a range,
  amounts that overflow the client's field become 32000). They are not drops of an item.
- Chances are per kill, ignoring party sharing, who may pick the bundle up and kill rules.

### Generated items

Slots 0/1 with an item number below 100 create a random item from the monster's level and the
killer's nation (the number is a grade code). The generator is deterministic given those, so the
tool computes the exact probability of every item it can create (verified against the server's
generator by a test). In the monster view these appear in a separate "Generated items" section:
the slot row shows the slot's chance, and the list below shows each possible item's own chance
(the item view includes them too). Armour is nation-specific: it is marked "Karus only" or
"El Morad only" and its chance is for a killer of that nation; weapons and accessories are the
same for both. "Yield" is how often the generator gives an item the client knows. The exports
list one row "Random generated item (grade code N)" with the slot chance instead of every item.
The current save has no generated-item slots; all of its slots are plain items or item groups.

## Names, levels and spawns

Monster names and levels come from the save's monster templates (every loot-table prototype has
one); the level used for generated items is the highest spawn level, as in the server. "Spawned"
means at least one world spawn row exists; zone names are the server's zone names.

## Limits

- It reports the rules stored in the save the tool opened, not a running server's memory.
- Items are shown by their client names; ids without a client name show as `Item <id>`.
- The PDF is uncompressed text, so it is larger than a compressed one but needs no libraries.

The tool reads the save when it is loaded. After a database update (for example
a new drop-rate migration), click **Load** again to see the new numbers.
