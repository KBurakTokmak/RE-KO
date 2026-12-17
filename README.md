# RE-KO

RE-KO is a Rust reimplementation of the KO **1453** server, aimed at
preserving the older game experience for singleplayer and small LAN sessions.
The current implementation works with the original 1453 Windows client.

The long-term goal is a reusable server library for both a standalone LAN server
and an in-process singleplayer host, followed by a new client. Today, development
focuses on the standalone server and core gameplay compatibility. A replacement
renderer/client and an in-process game host have not been implemented.

## What works today

- First-login password registration, password validation, permanent per-server
  nation selection, character creation, password-confirmed character deletion
  and persistent characters. One live game session per account.
- Maps load with the server’s local time. Players share hourly weather with zone-specific skies.
- Movement, sitting, location persistence, Town and zone gates, including
  walkthrough Eslant teleport triggers.
- Inventory, equipment, buying/selling, repairs, account storage, normal anvil
  upgrades, accessory compounding and eligible Reverse Scroll conversion using imported rules;
  class, race, level and stat equip checks.
- NPC population and supported shop, storage, dialog and quest interactions.
- Imported monster populations, roaming, aggression, ranged retaliation,
  chasing, physical attacks, monster spells (damage, area, poison and other
  damage over time, debuffs, stuns, drains), regeneration and source-based respawn timers. Rare
  bosses pick one source location per zone, respawn six hours after death, and
  reset on server startup. Town guards attack monsters near their posts; guard-damaged
  monsters give no rewards.
- Monster loot boxes, drop tables, item pickup, optional `cmd autoloot`, coins,
  solo/party XP and leveling to 80; death experience loss with delevel, and the
  priest resurrection refund.
- Bind points saved from map bind objects and used for respawn in that zone.
- Ordinary kill/item quests, rewards, progress notifications, level10 first job
  change, paid stat and skill resets at Kaishan, and up to **40 concurrent
  accepted quests** with separate kill counters.
- Combat and many Rogue, Warrior, Mage and Priest skills, including timed buffs,
  healing, drains, multi-arrow attacks, area spells and supported NPC debuffs.
- Mage party transport/Blink, NPC lightning stun/reactive armor and class
  player effects.
- PvP in Arena48 pits, Colony Zone/Ardream and war zones, plus native 1v1 and
  clan Arena challenges. Challenge results remain open.
- Scheduled events with operator control: Forgotten Temple waves and chests,
  Lunar and Dark Lunar Wars with invasion, and the Castle Siege War for Delos.
- HP/MP potions, natural regeneration, weapon and armour durability wear, item
  HP/MP drain and MP damage, and recovery updates.
- Eight-member parties with invitations, chat, shared XP/quest kills and loot routing.
- Private messages with the client’s whisper target and block controls.
- Persistent nation-specific clans: creation, invitations, member roles and clan chat.
- Source-based clan grades, Caitharos knight promotion, persistent capes and clan emblems.
- Private quest journal chat commands to list, inspect and abandon active quests.
- Nearby player presence, movement/equipment, skill/attack/level-up visuals and target HP bars.
- Native player trading with two-party confirmation, inventory/weight checks and atomic item/Noah exchange.
- Administrative test fixtures, server announcements, temporary chat mutes,
  an online roster, targeted disconnects, packet capture and a local-client
  startup profile.
- Admin-only 30,000-damage basic attacks, monster protection and native GM
  collision bypass, monster summoning by ID/name, coordinate and zone teleport;
  per-character skillbar save/load.

These are working subsets, not a claim of complete retail behavior. Some NPC
services, specialist quests, skills and multiplayer mechanics remain incomplete.
Terrain pathfinding, monster family assistance, advanced clan systems, Border Defence War and
King events are among the remaining systems. See the [feature backlog](docs/design/1453-feature-backlog.md).

## Player commands

Type these in All chat with the `cmd` prefix (plain text stays ordinary chat);
see [player commands](docs/player_commands.md) for usage and details:

- `cmd autoloot on|off`: automatic loot pickup
- `cmd quests`, `cmd quest <id>`, `cmd questcancel <id>`: quest journal
- `cmd town` (or `/town`): return to town
- `cmd rename`: rename with a Name Change Scroll
- `cmd donate <NP>`, `cmd donations`, `cmd clancontribution`: Knights clan NP fund
- `cmd bdw`: join or leave the Border Defence War queue
- `cmd`: list the commands in game
- Talking to bots (`party pls`, `add pls`, `sw pls`, ...): see [talking to bots](docs/player_commands.md#talking-to-bots)

## Run and develop

The supported target is **Windows 11 x64** with PowerShell and Python 3; building
needs Rust stable (edition 2024/MSVC). The repository contains the world template
(`data/world-template.json`: server world rules only, no players), so a fresh
`reko.db` is created automatically; you bring only the client. See the
[setup guide](docs/setup.md).

1. Install the KO 1453 client anywhere. The server asks for that folder on first
   start (or use `REKO_GAME_DIR` / `-ClientDir <path>`) and remembers it in the
   ignored `local-data/client-dir.txt`.
2. Nothing else: a missing `reko.db` is created from the tracked world template
   on first start (or keep an existing `reko.db`).
3. Double-click `server_starter.bat` (or run `.\scripts\Start-ServerWatch.ps1`).
   `server_stopper.bat` stops it.
4. Connect with the client, optionally via `scripts/Start-LocalClient.cmd`.

For development: `cargo build --workspace`, `cargo test --workspace` and
`cargo clippy --all-targets -- -D warnings`, with `REKO_GAME_DIR` set; several
integration tests skip when local inputs are absent. See [testing](docs/testing.md).

Tools: `admin-tool/Start-AdminTool.cmd` edits a save while the server is stopped;
`drop-tool/Start-DropTool.cmd` shows drop rates (monster to drops, item to monsters) and
exports them to CSV/PDF, read-only (see the [drop tool](drop-tool/README.md)).

The server runs in the background with login on TCP 15100 and game traffic
on TCP 15001. For an attached terminal session, use `cargo run -p reko-serverd`.
The daemon stores characters and rules in local `reko.db`.
Startup checks and migrates that save while preserving players. A missing save
is created from the tracked world template; see [database setup](docs/setup.md).

**Trusted networks only:** passwords are validated, but the legacy game-session
handoff still uses a temporary IP association and the default listeners bind
all interfaces. Do not expose this development server to the public internet.
See [accounts](docs/re/accounts.md) for first-login registration and migration.

## Repository layout

| Path | Purpose |
| --- | --- |
| `crates/reko-server` | Authoritative gameplay, protocol handlers and SQLite persistence |
| `crates/reko-serverd` | Standalone server executable |
| `crates/reko-common` | Shared constants and game installation discovery |
| `crates/reko-assets` | Original table reader and cipher |
| `crates/reko-tools` | Asset inventory/table inspection CLI and local startup helper |
| `admin-tool` | Local web admin and database editor for characters and accounts (`admin-tool/Start-AdminTool.cmd`) |
| `drop-tool` | Read-only drop rate browser and CSV/PDF exporter (`drop-tool/Start-DropTool.cmd`) |
| `scripts` | Server/client launch, offline imports, diagnostics and test setup |
| `docs` | Current setup, architecture, protocol findings and feature backlog |

## Data and scope

Original client tables and verified native packet behavior take priority.
Available 1453 server references guide world data and mechanics; Open-KO1298/9
and later2086 references provide corroboration where appropriate. Version
differences and intentional local rules are recorded in the documentation.

This repository contains no original game binaries, assets, private-server
packages, database backups, personal saves or packet logs. Obtain any required
reference material separately. The project is independent of the original game
and does not include permission to redistribute its files.

Start with the [documentation index](docs/README.md) and
[contribution rules](AGENTS.md). The Rust workspace declares the MIT license;
see [LICENSE](LICENSE).
