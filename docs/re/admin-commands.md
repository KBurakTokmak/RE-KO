# Chat commands

Type these in **All** chat without a leading slash; the original client can
swallow unknown slash commands. Admin commands need the character's database
administrator role, which is rechecked on every command. For other characters
the same text is sent as ordinary chat. Details and evidence are in
[admin testing](admin-testing.md).

## Admin commands

| Command | Usage | Description |
| --- | --- | --- |
| `op players` | `op players [page]` | Private online roster, five names per page, with zone |
| `op kick` | `op kick <name>` | Disconnect a character; the account can sign in again |
| `op announce` | `op announce <text>` | Server announcement (`WIZ_CHAT` type 8, `#### NOTICE : text ####`, top of the screen) to every player in all zones |
| `op mute` | `op mute <name> <1-60>` | Mute the character's account for N minutes |
| `op unmute` | `op unmute <name>` | Remove a mute |
| `op ban` | `op ban <name\|@account> [30m\|12h\|7d\|perm] [reason]` | Persistently ban the character's (or `@`-named) account, permanent without a duration; disconnects it if online. Own and administrator accounts are refused |
| `op unban` | `op unban <name\|@account>` | Lift an account ban |
| `op bans` | `op bans [page]` | Active bans, five per page, with time left, operator and reason |
| `op rate` | `op rate [exp\|np\|coin\|all <1-10>]` | Show or persist the server-wide multipliers for monster experience, monster national points and Noah pickups (default 1x; decimals such as 1.5 allowed) |
| `op bots` | `op bots [merchant\|hunter\|natural <count>\|natural reset]` | Show or persist how many server-only bots stand, three independent populations with their own ids and counts: `merchant` (alias `trader`) stall bots appear or leave at once; `hunter` (alias `grinder`) seeded bots log in, or walk to town and log out, over the next minutes; `natural` (aliases `player`, `real`) level-1 characters that earn everything and play about 16 hours a day and stand as merchants for the rest (the count is how many are online; rested accounts of any level fill the level bands, see the social notes). All default to 0 on a new save; counts above the configured limits (110 merchants, 250 hunters, 3,000 natural; resting merchants use further ids) are capped. Without arguments it shows standing, set and maximum of each. `op bots natural reset` deletes every natural bot's character, items, inn, quests and clans (player clans, seeded hunters and merchants stay) on the next hunting tick; the stored count is kept, so new level-1 characters are then made |
| `op invade` | `op invade <zone> on\|off` | Make a zone's guards and towers attack enemy-nation players; for homelands 1 and 2 it also arms that nation's NP-paying NPCs (passive, enemy-damageable) until `off` |
| `op weather` | `op weather clear\|rain\|snow <0-100>` | Set world weather until the next hour |
| `op pvp` | `op pvp [on\|off]` | Show or persist whether bots take part in PvP (default on). Off brings them home from Ardream, Ronark Land and Bifrost and keeps them out of new Border Defence Wars; on sends them to Ardream and Ronark Land at once; players and the events themselves are not affected. It holds after a restart |
| `op event list` | `op event list` | Configured event schedule rows |
| `op event status` | `op event status` | Running events: phase, stage, scores, owner |
| `op event start` | `op event start temple [level]\|lunar [61\|62\|64]\|darklunar\|siege\|bdw` | Start an event now; the temple level picks the bracket; a zone outside the war's rotation is refused; `bdw` opens the Border Defence War sign-up |
| `op event stop` | `op event stop <event>` | Stop at once: despawn, no rewards, players leave |
| `op event advance` | `op event advance <event>` | Skip temple sign-up or to the next wave, war to the half-time result, siege countdown; BDW sign-up close, then fight start, then time-out |
| `op king status` | `op king status` | Both nations: election phase, king, tariff, tax pool, treasury, candidates |
| `op king start` | `op king start [karus\|elmorad]` | Begin nomination now (default both); refused while an election runs |
| `op king advance` | `op king advance [karus\|elmorad]` | Skip to the next phase: pre-election, election, then the count and coronation |
| `op king stop` | `op king stop [karus\|elmorad]` | Cancel the election and clear lists; the king stays |
| `op king crown` / `dethrone` | `op king crown <karus\|elmorad> <name>`, `op king dethrone <nation>` | Appoint a same-nation character, or remove the king |
| `/Prize` (player, king) | `/Prize <User ID> <Amount of Coins>` | Native king chat command; prize from the treasury to an online same-nation player; invalid requests are answered -2 (see [king](king.md)) |
| `op king fund` | `op king fund <karus\|elmorad> <coins>` | Administrative grant to the national treasury (king events cost treasury coins) |
| `op event result` | `op event result karus\|elmorad\|draw` | Decide the running war |
| `op event result bdw` | `op event result bdw <room> karus\|elmorad\|draw` | Decide one Border Defence War room (`op event status` lists rooms) |
| `gmvisible` | `gmvisible on\|off\|status` | Show or hide this admin to normal players (session only) |
| `teleport`, `tp` | `tp <x> <z>` | Warp within the current zone to map coordinates |
| `goto`, `tpto` | `goto <name>` | Move yourself to an online character, hunting bot or merchant bot, in any zone |
| `summon`, `tphere` | `summon <name>` | Bring an online character to you, in any zone; applied within a quarter second by their own connection (a dead player is refused). A hunting bot (seeded or natural) is brought on the bot squad's next tick, leaves its party (also one with a player), waits a minute and then hunts from an area of that zone (refused where bots have no area); merchant bots keep their stall |
| `zonechange` | `zonechange [id\|name]` | Move to a zone; no argument lists zones |
| `spawn`, `+monsummon` | `spawn <id\|name>` | Summon one temporary monster next to you |
| `mobfind` | `mobfind [page] <name>` | Search monster prototypes by name |
| `bossstatus` | `bossstatus [name]` | Natural rare boss positions or respawn timers in this zone |
| `hurt` | `hurt <amount>` | Damage yourself for testing (stops at 1 HP) |

Admins also have fixed 30,000-damage basic attacks, monster protection and GM
collision bypass; see [admin testing](admin-testing.md).

## Player commands

Player commands are listed in [player commands](../player_commands.md).
