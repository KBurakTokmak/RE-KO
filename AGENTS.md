# Contributor guide

RE-KO is a Rust server for the original 1453 client, for singleplayer and small LAN sessions. Start with the [README](README.md) and the [subsystem notes](docs/README.md). Development reference sources and their evidence order are described outside this repository (workspace notes). Use the [backlog](docs/design/1453-feature-backlog.md) to find gaps and confirm them in the current code.

## Before changing gameplay

- Fetch and compare Git history, preserve local work, and verify the running server and available test inputs. Run a [baseline](docs/testing.md).
- After pulling, run `python scripts/database_manager.py check`. Apply outstanding migrations with the server stopped and the save backed up. Use the [setup guide](docs/setup.md) for fresh databases and missing inputs.
- Follow owner requirements and original 1453 data and native behavior first. Compare the supplied 1453 server and Open-KO, using 2086 as supplementary evidence. Record meaningful version differences and unresolved questions beside the subsystem.
- Keep original client installations and reference packages read-only. Obtain explicit owner approval for any new isolated-client file or process-memory change. Keep existing server-only balance decisions and approved client remedies.

## Implementation

- The server owns gameplay and SQLite owns runtime persistence. Validate ownership, costs, scope and repeated requests. Commit transactions before reporting success. Keep administrative grants separate from ordinary defaults.
- The world template `data/world-template.json` is tracked (owner decision): world rules only, never players. A missing save is created from it. Change world rules only through ordered migrations in the database manager with data kept in the repository, then refresh the template (`export-template --replace`) in the same commit.
- Register persistent data changes with the database manager, keep schema versions aligned, and test fresh creation, upgrades, rollback and repeat runs. Preserve local saves and customizations.
- Keep gameplay portable and paths configurable. Isolate platform-specific unsafe code and explain its safety. Preserve source attribution.
- Tracked docs and comments must not name private reference files or paths (supplied server sources, local exports, client dumps); others cannot obtain them. Describe the behavior and its evidence in general terms ("known 1453 server behavior", "native client"). Public sources such as [Open-KO](https://github.com/Open-KO) may be linked. Many older entries still cite private files; replace them when touching those lines.
- The repo must work on its own: never assume or reference a parent or sibling folder, and never hard-code where the client is installed (use `REKO_GAME_DIR` or `local-data/client-dir.txt`, see `scripts/client_dir.py` and `scripts/ClientDir.ps1`). Tools that need private reference folders live outside the repo.
- Never write the game's full name in code, docs or comments; say "KO".
- The offline admin tool (`admin-tool/`) must stay in step with persistence: a new character or account table, item rule or password change belongs in its `ops.rs`/`admin_api` surface when an admin should be able to edit it, and the `online_characters` table (server writes it at character select and removes it at disconnect) is what keeps it from editing live characters.
- The read-only drop tool (`drop-tool/`) must stay in step with the loot semantics in `loot.rs` and `loot_generation.rs`: a change to slot rolls, item groups, generated items, coin amounts or the valid-item filter belongs in `drop_api.rs`/`drop-tool/src/data.rs` too (the generator's exact distribution is checked against `generate` by a test).
- Every new chat command gets a row in [chat commands](docs/re/admin-commands.md) (admin) or [player commands](docs/player_commands.md) (player); a new player command also gets a line in the README's Player commands list and in `chat::PLAYER_HELP`. Player commands are reached only through the `cmd` prefix (or a slash), never as bare words, so they cannot swallow ordinary chat.
- Keep maintained docs concise. Update existing subsystem notes and remove obsolete reports and broken references. Keep private assets, binaries, player saves and other databases (the world template is the exception), captures, credentials, generated research and test output outside Git.

## Verification and review

- Run `cargo fmt --all -- --check`, `cargo test --workspace` with available original assets, and `cargo clippy --all-targets -- -D warnings`. Follow [testing](docs/testing.md) for database checks and native-client coverage.
- Before every substantial commit, have a separate subagent review the complete change against the request and reference behavior. Focus the review on breaking other existing functionality and on gameplay edge cases (death, zone change, disconnect, relog, party/clan, full bag, concurrent players, replayed packets). Fix confirmed findings, rerun affected checks, and have the reviewer verify substantive fixes.
- If a test fails, decide from the references whether the test or the code is wrong before changing either. Do not weaken assertions just to make them pass.
- Report validation and remaining in-game checks.

## Workflow

- Agents may work autonomously in this repository. Commit directly to `main`; there are no pull requests until the project is mostly complete.
- Push after a patch is verified (fmt, tests, clippy, review and any relevant live check), or whenever the owner says to push.
- This is a dev server: agents start, stop and restart it whenever needed without asking (`server_starter.bat` / `server_stopper.bat`). Launch them detached, for example `cmd //c start "" server_starter.bat` from Git Bash, and do not wait on them: the starter keeps child handles open and blocks the agent's shell. Check the 15100/15001 listeners afterwards. When the owner should test something in-game, just tell them to start or restart the server.
- For large features (many skills, monsters, items or recipes), work in a loop: inventory the full scope from references and tables, implement in tiers, then have an independent subagent compare the implementation against that inventory. Repeat until everything is implemented or each remaining gap is documented with the missing evidence.
- There is no handover file. Record durable findings in the relevant subsystem doc and cross-cutting rules here.

## High-impact gotchas

Record only major, recurring or cross-cutting traps here (protocol, locking, transaction, or lifecycle invariants that cause silent failures). Skip minor one-off bugs so this section stays concise.

- **Lock and transaction order:** Acquire `lobby.events` (event controller), then the monster world (`World.inner`, including its `pay` closures), then `lobby.db`, then `lobby.social`; skip any you do not need, never reverse two. Kill bookkeeping locks `social` under `World.inner`, so never call a `World` method that locks `World.inner` while holding `social` or `db`: collect what you need, release, then call it. Inside an active SQLite transaction (`tx`), use `skills::save_in(&tx, ...)`—never `skills::save`, which opens a nested transaction and fails.
- **Native 1453 `LS_LOGIN (0xF3)` account echo:** `0xF3` must return `[0xF3, 1, premium:u16 (-1, no premium), len:u16, account_bytes]`; omitting the account name causes the client to overwrite its stored account ID with `""` and fail `WIZ_LOGIN (0x01)` reconnects (including Select Character).
- **Local reference inputs must be portable:** Any new runtime read from ignored `logs/` inputs (for example `logs/reference-rules/*.csv`) must be migrated into SQLite through `scripts/database_manager.py` (preferred) or registered in its `INPUTS`. Otherwise fresh installs from a world template silently run without it. Check that the input is 1453 data, not a 2086 export (see `MAGIC_TYPE1` in [combat](docs/re/skills-combat.md)).
- **Death/respawn scroll preservation and PvP visuals:** On death and respawn, clear temporary effects with `travel::clear_zone_effects` (not `buffs.clear()`) so item-backed Type 4 scrolls persist, and replay `utility::buff_restore_packets` on respawn so the client restores icons/effects. Do not exclude victims of offensive `0x31 03` PvP skills via `direct_recipient` in `visuals.rs`.
- **Changing another online player's save:** a task that edits someone else's skills, items or level/XP must update the save, the hub copy (`hub.players`) and flag `skill_refresh`, `refresh` or `progress_refresh`; otherwise that player's own task overwrites the change with its stale session.
- **Hunter damage and rewards:** hunting bots credit damage to `Mob.damage_by` under `#<id>` keys. Any code that pays or credits a kill (loot, coins, XP, NP, quests, events, parties) must read `Mob::reward_damage()` (players only), never `damage_by` directly, or a `#<id>` key is credited as a character. Hunters do count in the shares: XP/NP use the total including hunter damage (`Hub::death` takes `hunter_damage`), and a hunter with more damage than the best player/party takes the loot (`Mob::hunter_won_loot`, no drop box). Hunters also level, party, change areas and log in and out (`hunt_life.rs`); their progress is saved in the runtime table `hunt_bots` (migration `054`, never part of the world template, not editable by the admin tool because nobody can log in as a hunter). Heals go to hunters only, never to a player. Natural bots (`op bots natural`, ids from `bots::NATURAL_FIRST`, tables `natural_bots`/`natural_bot_items`, never in the template) are paid through a queue instead: kill bookkeeping reads `Mob::natural_damage()` (`World::queue_natural_credits`/`natural_loot`) and the squad applies the player XP formula; never credit their `#<id>` keys as a character, and keep the three bot populations' ids, counts and names independent.
