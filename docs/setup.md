# Setup and operation

## Prerequisites

- Windows 11 x64, PowerShell and Python 3.
- Rust stable with the MSVC toolchain and Visual Studio C++ build tools.
- Your own compatible KO 1453 client installation, in any folder.

Nothing is assumed about where the repository or the client lives.

## Client folder

The server and the helper scripts need the client folder (it must contain `Data`
with the `.tbl` files and the supported client executable). It is resolved in this order:

1. `-ClientDir <path>` passed to `server_starter.bat`, `Start-ServerWatch.ps1`,
   `Start-LocalClient.cmd` or `Prepare-LocalClient.ps1`;
2. the `REKO_GAME_DIR` environment variable;
3. the path saved in the ignored file `local-data/client-dir.txt`.

If none is set, the starter asks once (folder picker, or a typed path), validates
the folder, saves it to `local-data/client-dir.txt` and passes it to the server.
To change it later, edit or delete that file. Python tools use `scripts/client_dir.py`
and PowerShell tools `scripts/ClientDir.ps1`, so they all agree. Without a
configured folder, asset loading fails and names the missing files.
The client executable is found by its SHA256 (or `REKO_CLIENT_EXE` names it); an
arbitrary client build is not interchangeable with the verified executable.

NPC quest scripts (Lua) are tracked in `data/quest-scripts/`: the server runs them
for quest conditions, branching, exchanges and rewards. Only scripts named by the
world's quest rules are kept; `REKO_QUEST_SCRIPTS` can point at another folder.

## Database

`reko.db` is the save. A missing save is created automatically from the tracked
world template `data/world-template.json`, which holds only server world rules
(spawns, drops, AI, upgrade/economy/skill rules and the combat coefficients),
never accounts, passwords, characters, clans or grants. Owner balance rules such
as the cheaper potions (`config/item-balance.json`) are applied on top by the
database manager, so a fresh world and an existing one end up the same.

### Updates

Code, schema and world content have separate versions. After pulling, run:

```powershell
python scripts/database_manager.py check
```

Exit code 2 means preparation is needed; it does not modify the save. With players
logged out normally and the daemon stopped, run `python scripts/database_manager.py update`.
`Start-ServerWatch.ps1` runs the same update after building and before opening the
ports, and creates the save when it does not exist. An update is staged on a
disposable copy, validated and published only on success, with the prior save
backed up under `logs/`. Damaged saves, conflicting local rule edits and newer
unsupported versions stop startup with an error; they never trigger a reset.

### Changing world rules

Every world-rule change is a named, ordered migration in
`scripts/database_manager.py` (data embedded in tracked files such as
`config/item-balance.json` or `scripts/set_item_data.py`, never read from outside
the repository). Migrations run once on existing saves and on freshly created
ones, so players keep their characters. After adding one, refresh the tracked
template from an updated save so new installs start current:

```powershell
python scripts/database_manager.py export-template --replace
```

The export writes one table row per line with a stable order, so the Git diff
shows exactly which rules changed. Review it before committing.

An intentional factory reset is available, with a backup of the old save:

```powershell
python scripts/database_manager.py reset --confirm-reset reko.db
```

This removes **all** accounts, characters and clans and rebuilds from the
world template. It is never part of pulling or normal startup. `--db`, `--template` and `--server` select other paths. Do not use a save database as a
template. A template checksum detects damage; accept templates only from trusted
sources, and use a matching client version.

## Start and stop

Double-click `server_starter.bat` in the repository root to build and start
the background server and its client-startup watcher. Double-click
`server_stopper.bat` to stop this checkout's server/watcher and checkpoint
the save for copying (Python is required for the checkpoint). The scripts
resolve paths from their own location.
The start BAT runs `git pull --ff-only` before starting and cancels startup if
the update fails. The stop BAT attempts the same update after stopping, so a
network or Git error cannot prevent shutdown. Pull never forces a merge or
discards local changes; resolve any reported conflict before restarting.
Direct PowerShell invocation does not pull updates.
Both startup paths prepare the SQLite save through the database manager before
launch. Direct `cargo run -p reko-serverd` initializes schemas only; run the manager
first when content migrations are pending.

```powershell
# Background daemon, capture and client-startup observer
.\scripts\Start-ServerWatch.ps1
# The same with a faster compile, for quick edits: the server itself is several times slower
.\scripts\Start-ServerWatch.ps1 -DevBuild
# Follow the current capture; Ctrl+C stops this viewer only
.\scripts\Watch-Server.ps1
```

The start script records the daemon PID in `logs/server.pid`. To stop that
specific daemon after checking its executable path:

```powershell
$serverProcess = Get-Process -Id ([int](Get-Content logs/server.pid))
$expectedExe = Join-Path (Get-Location) 'target\debug\reko-serverd.exe'
if ($serverProcess.Path -ne $expectedExe) { throw 'Unexpected executable' }
Stop-Process -Id $serverProcess.Id
```

Alternatively, `cargo run -p reko-serverd` runs in the terminal; Ctrl+C stops it.
Stop the daemon before replacing its Windows executable or importing game data.
Ports are15100/login and15001/game; the server binds all interfaces.
The starter uses automatic game addresses without prompting. Each login connection
receives the local IPv4 address it connected to: localhost, LAN or VPN. This uses
socket metadata, without scanning interfaces or echoing the client's source IP.
Clients configure the host's reachable IPv4 in their own Server.ini. Allow inbound
TCP15100 and15001 on the host firewall for the trusted LAN/VPN.

Only if automatic selection is unsuitable (for example NAT/proxy hosting), force
an advertised IPv4 explicitly:

```powershell
.\server_starter.bat -AdvertiseIp 192.168.1.50
```

Omit the option, pass `-AdvertiseIp auto`, or an empty value for automatic mode.
For direct `cargo run -p reko-serverd`, `REKO_ADVERTISE_IP` provides the same optional
override; absent/empty/auto means automatic. Explicit localhost means127.0.0.1.
An override applies to all login clients, so they must reach that advertised host
and use a consistent login/game route. Invalid/non-host addresses fail at startup.
The PowerShell starter clears inherited overrides in automatic mode and restores
the caller's environment afterward; nothing is saved in SQLite or committed.

Public hosting and reliable simultaneous clients behind one IP remain
unsupported; see [accounts](re/accounts.md).

## Client and persistence

Use `IP0=127.0.0.1` for a local server or the host LAN/VPN IPv4 for remote
play in the selected client copy's Server.ini. Scripts never modify your original client installation. With the
server running, double-click `scripts/Start-LocalClient.cmd`. Its hash-checked
startup profile is described in [client startup](re/client-startup.md).
If the legacy XTrap child closes the client on this machine, prepare the isolated
copy once with `scripts/Prepare-LocalClient.ps1`, then use the same CMD launcher.
Preparation preserves your original installation and requires roughly1.1GB of
local space. The copied profile disables the XTrap child; its API DLL remains.

`reko.db` is the authoritative save and imported world-rule store. Preserve its
WAL state when backing up a live server: use SQLite's backup API, or stop the
server and use a consistent database copy. Saves, backups, logs and local input
exports are ignored by Git. Test-fixture/grant scripts are optional offline
tools; they are not part of normal character creation or startup.
