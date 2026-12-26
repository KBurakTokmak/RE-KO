# RE-KO admin tool

A local web admin and database editor for RE-KO saves, mostly for characters.

## Start

Double-click `admin-tool/Start-AdminTool.cmd` (or run `admin-tool\Start-AdminTool.ps1`).
The starter:

1. finds the client folder (`REKO_GAME_DIR`, then `local-data/client-dir.txt`, else it asks once);
   the item tables come from its `Data` folder;
2. installs what a fresh Windows machine lacks: Rust (`winget`, else a direct `rustup-init` download),
   the `stable-msvc` toolchain, and the Visual Studio C++ Build Tools (several GB, a UAC prompt and a long
   wait; if the unattended install fails the exact `winget` command is printed);
3. builds `reko-admin` in release mode and starts it.

The tool binds a free port on `127.0.0.1` only and opens your default browser. Choose the save in
the page (the repository's `reko.db` is preselected, other `.db` files can be typed in or picked with **Browse…**, which opens the system file dialog) and it loads.
Options: `-Db <path>`, `-Port <n>`, `-NoBrowser`, `-SkipBuild`. Close the console window to stop it.

## What it does

- **Search** characters by name, account, nation, race, class and stage, level, clan, zone, online
  state, Noah and national points; sort by any column.
- **Overview** edits level, experience, Noah, national points, base stats, free stat points, skill
  points per tree, HP/MP and position (with "move to home town").
- **Administrator**: the Overview tab grants or removes a character's administrator rights
  (`character_privileges.is_admin`, the server's only admin source; per character, not per account).
  The server reads it at login, so it works from the character's next login; the Account tab marks
  admin characters. Use it to make a new admin or to get admin rights back.
- **Equipment, Bag, Inn, Costumes** show every slot with the item's display name, upgrade level,
  count, durability and a sealed marker. Equipment is laid out like the in-game inventory panel
  (left/right as seen on screen); the shoulder slot takes no 1453 item. Click a slot to change the upgrade level
  (for example `Dark Vane(+7)` to `Dark Vane(+10)`), count, durability and seal flag, replace
  the item through the item picker, clear it, move it, or swap it with an occupied slot. The inn is shared
  by every character of the account.
- **Item picker** lists items by the name shown in game (one row per name, upgrade levels folded
  together; a generic base such as "Rare Accessories" contributes "Elf-Metal Earring", "Elf Ring", ...).
  The name filter ignores case, spaces and punctuation ("elf metal" finds "Elf-Metal Earring"). Other
  filters: base id, kind, worn-on slot, class, nation, race, required level, attack, defence and
  stackability. Picking a row lists its upgrade levels.
- **Account** tab: set the password (up to 16 characters, encoded as the client sends it, so the native client logs in
  with it at once), reset the seal password, set the inn Noah, ban/unban, list the account's characters and
  search other accounts.

- **Bots** (header button): read-only bot roster with name, population, nation, class,
  zone, level and online filters, zone names, sortable columns and 100-row pages. Select a natural bot to
  view its level, XP, Noah, position, equipment, inventory, bank and quest journal.
  The overview shows where its stat and skill points are and the skills they opened;
  the save does not hold them, the server's own rule works them out from level,
  build and seed. Items show the client's pictures, and their attack, defence,
  bonuses and requirements on hover (characters' items too); the equipment tab adds
  up what is worn, without set bonuses. "Find item" lists an item (by name, ID, grade
  or upgrade) in the equipment, bags and banks of all natural bots the other filters
  let through; a click opens the bot at that slot.
  Item names and quest titles come from the client tables. Active quest entries
  include saved kill counters and current bag counts for exchange requirements.
  Refresh manually or every 15 seconds. Online state reflects the last server
  save (natural bots save roughly every 15 seconds, seeded hunters on their
  longer save interval). A server start clears every saved flag and sets it
  again as each bot logs back in, so a bot that has not come back is shown
  offline. With the server stopped, bots in the main save are shown
  offline. Backups show their recorded online state. Seeded hunters have saved
  identities and progression, with generated gear and no saved bag, bank or
  wallet. Merchant bots have only a configured count; their individual stalls
  are runtime-only. Older saves without bot tables display an empty roster.

- **Prices** (header button): the lowest and highest price natural bots ask on their
  stalls for every item, one column per plus level, with name, ID, grade, type, class
  and level filters and sorting by any column. The server's own price rule works them
  out from the open save; the spread comes from 64 rolls. Hover a price for the exact
  numbers, the item ID and what an NPC pays. Reverse items are listed only when that grade is chosen. Items of the same name and prices (one per
  race, say) share a row. Merchant bots use the same rule for most of their stock.

- **Item search** (header button): finds every item of a name (or an item ID) and, for the
  one you pick, the monsters that drop it: level, zones with spawn counts, whether it is a
  boss, the versions (plus levels) it drops and the chance per kill. Items are grouped by
  name, type and grade; those some monster drops come first. Chances come from the
  [drop tool](../drop-tool/README.md)'s model of the open save. Monsters that stand nowhere
  now are listed last and not counted. Chests, quests and NPC exchanges are not searched.
  Click a monster to open its loot.

- **Log** (header button): the latest 2,000 anvil attempts of bots and players (who, the item,
  what it became or that it burned, the scroll, the Noah paid, the zone) and the latest 2,000
  unique finds from monsters, chests and fragments. Filters: character, item name or ID,
  result, lowest plus level aimed at, bots or players. Hover an item for its tooltip. The
  server writes the entries to the runtime table `item_log` with the bots' rows, within
  about 15 seconds.

- **National Points** (header button): players and natural bots by their total or monthly
  National Points, with nation, level, clan and the ranks the server gave them (top 100 of
  each nation, renewed every 5 minutes; admins get none, a bot is ranked by its total only
  above the 300 everybody starts with). Filters: name, nation, bots or players. Click a row
  to open the character (and edit its points) or the bot.

- **Monster drops** (header button): search monsters by name or id, see coins, drop table and which
  other monsters share it, and edit the base coins (with the resulting 70-100% range, capped at 32,000)
  and the five loot slots. Slots 0-1 are a generated item (grade code) or an item group; slots 2-4 hold one
  fixed item. Each slot has a chance (percent, shown as 1 in N) and its effective per-kill probability. The
  client loot window has room for coins plus five items, hence five slots; to give a monster more than three
  fixed items, put them in a group in slot 0 or 1. A group has exactly 30 entries and the server picks one
  per kill (any other size drops nothing): "Fill group from list" repeats the chosen items round-robin to
  30 for equal weights, and the group view shows each item's share and per-kill probability. A shared drop
  table or group can be edited in place (the page says how many monsters it affects) or copied so only this
  monster changes; a monster without a loot row gets a new table on save. Copying a group on a shared
  table copies the table as well, and when a table is copied every group the edit touches is copied too, so
  other monsters never change by accident. New tables and groups get ids from high ranges (tables from
  50,000, groups from 900,000) so future world migrations do not collide with them. Items must be ones
  the server's loot can hand out (the client item tables, quest items included). A slot that keeps its
  stored value is never refused, so old rules the editor would not create can stay (the page warns). One save is one transaction. The server reads loot only at startup, so the page always says
  to restart it; edits are allowed while a server runs (world rules, not live characters) with a stronger
  notice. Edits live in the save, not in the tracked world template.
- **Monster experience** (same tab): the monster editor shows and sets the experience and national
  points per kill (0..=2,000,000,000). They live in the monster reward rows of the save as JSON strings,
  which the edit keeps; a monster without a reward row gives no experience and no row is created. The
  server reads them on every kill, so no restart is needed (unlike drops). The server's live XP rate,
  buffs and level-difference scaling stack on top. "Multiply all monster experience" (above the monster
  list) previews and applies new = round(old x multiplier) to every monster in one transaction
  (multiplier above 0, at most 100; results clamp to 2,000,000,000). Applying twice compounds, and
  rounding means 0.5 then 2.0 may not restore the originals: the session backup is the way back.

- **Monster hit points and defences** (same tab): the monster editor shows and sets hit points
  (1..=2,000,000,000), defence and the six resistances (0..=65,535 each; the server stores u32 and u16).
  A save writes only the fields you changed, to every spawn of the monster in the world, its spawn
  template (used by GM spawns; other keys kept) and, as strings, the informational `iHpPoint`/`sAc`
  of its reward row. If the spawns disagree the page lists the fields and a save sets them all. A monster
  with no spawn shows that and cannot be changed (a template-only monster still updates the template).
  The server reads these at startup, so restart it, unlike experience.

Drop, experience, hit point and defence edits live in the save. `export-template --replace` from a save that has them bakes
them into the tracked world template, so export only from a clean save.

## Safety

- **Online characters are never edited.** The server records the selected character in the
  `online_characters` table (written at character select, removed at disconnect, cleared at server
  start; migration `027-online-characters`). Item, stat, Noah and inn edits are refused while a row exists,
  because the live session would overwrite them. Password and seal-password changes are allowed any time.
  The marks are only believed while a server accepts connections on the game port (127.0.0.1:15001);
  with no server running they are leftovers of a kill or crash and count as offline (the page says so).
  `Stop-Server.ps1` also clears them. "Clear online flag" is refused while a server is running.
- **Ban** applies at the next login or character selection; it does not disconnect a player who is online.
- **Skills** tab: free skill points and the points of each skill tree, validated against the level budget
  (two per level from level 10, free plus trees; tree caps follow the server's allocation rules). The save
  stores no learned-skill list, the server derives learned skills from class, level and tree points, so the
  tab lists them read-only. The skill bar is not shown. "Adjust points to level" (Overview tab) resets the
  free stat points and free skill points to the level budget minus what is already spent.
- **Backup first.** Before the first write of a session the save is copied with SQLite's online backup to
  `logs/admin-backup-<timestamp>.db` (one single-step copy, so a busy server cannot stall it). The first write also runs the server's idempotent schema init so older
  saves gain missing tables.
- Every edit is one immediate transaction and is validated by the tool: item ids must exist, counts are
  `1..stack limit` (non-stackable items hold 1), durability `1..max` (extension included), slots in range,
  Noah up to the server's 2,100,000,000 cap, stats `1..255`, skill points within the server's tree rules.
- Equipment must go into a slot that accepts the item (the server's slot rules, two-handed weapons need
  both hands free). Class, race, level and stat eligibility only warns; tick "Allow ineligible" to override.
- The page is served only to `127.0.0.1`; requests with another `Host` or `Origin` are refused.

## How names and variants work

An item id is `base id + extension id`. The base row (item table) holds the name, slot, limits and
requirements; the extension row (per-group table) holds a header, an optional owning base id, and bonuses.
Display names are composed from both (`reko_server::admin_api::ItemCatalog`):

- an extension that names its own base item, or whose header already contains `(+n)`, shows the header
  (`Dark Vane(+10)`; `<selfname>` quest weapons show `<owner>`);
- a header that occurs once in a table without a level is a full name (event pendants);
- otherwise it is a modifier: `<header> <base name>(+level)`, with the plain `Upgrade` header and blank headers
  omitted (`Dagger(+1)`, `Burning Dagger(+3)`);
- the level comes from `(+n)` in the header, else the trailing number of the extension's remark, else the
  position in its series (blocks of 10 or 30 rows).

The variants offered for a base item are the generic rows of its group plus the rows authored for that base.
The composed names for modifier rows are inferred from the table layout, not read from the client.

## Limitations

- The server must not be running the character being edited; there is no live editing.
- Clan membership, skills, quests, friends and mail are not editable. Generated-item slots (grade codes)
  are edited as codes only; use the drop tool to see what a code generates.
- Moving or placing items does not check bag weight. Costume slots accept any costume item.
- Experience is capped below the level's threshold (the server stores progress within the level).
- Level changes do not grant or remove stat/skill points; set them on the Overview tab.
