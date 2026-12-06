# Documentation

This is the maintained documentation set. Session transcripts, capture files,
generated exports, account lists and deployment history do not belong here.

| Document | Use |
| --- | --- |
| [Setup](setup.md) | Required inputs, build, data import and start/stop commands |
| [Architecture](architecture.md) | Workspace, authority, persistence and current limits |
| [Testing](testing.md) | Automated checks and useful in-game regression tests |
| [Feature backlog](design/1453-feature-backlog.md) | Selectable missing/partial systems with source pointers |
| [Protocol](re/protocol.md) | Native packet layouts and UI ownership requirements |
| [Parties and clans](re/social.md) | Online players, party rewards/loot, nation-specific clan membership |
| [Letters](re/letters.md) | Mailbox packets, postage, attachments, expiry and persistence |
| [Accounts](re/accounts.md) | First-login password registration and permanent server faction |
| [Admin tool](../admin-tool/README.md) | Local web editor for saves: character search, stats, items, inn, accounts, monster loot |
| [Drop tool](../drop-tool/README.md) | Read-only drop rates: what a monster drops, which monsters drop an item, CSV/PDF export |
| [Chat commands](re/admin-commands.md) | Admin chat commands with usage |
| [Player commands](player_commands.md) | Player chat commands with usage |
| [Admin testing](re/admin-testing.md) | Fixed damage, monster protection, GM collision, monster summoning and coordinate teleport |
| [Skillbar](re/skillbar.md) | Per-character native shortcut save/load |
| [Tables](re/tbl.md) | TBL cipher and binary layout |
| [Skills and combat](re/skills-combat.md) | Supported effects, formulas, costs and known gaps |
| [World and services](re/world-services.md) | Spawns, AI, loot, equipment, merchants and travel |
| [Scheduled events](re/events.md) | Forgotten Temple, Lunar/Dark Lunar War, Castle Siege, schedules and event rewards |
| [King system](re/king.md) | Elections, king tax, treasury and king events |
| [Quests and progression](re/quests-progression.md) | Concurrent objectives, exchange safety, XP and promotion |
| [Upgrade rates](re/upgrade-rates.md) | Table rates versus effective normal-upgrade probabilities |
| [Client startup](re/client-startup.md) | Timed-exit diagnosis and supported local launcher |

Record durable findings beside the relevant subsystem, with the source path or
native address and whether behavior is observed, inferred or deliberately chosen.
Update existing claims when behavior changes instead of appending contradictory
historical updates. Keep generated reports and raw/decompiled data outside Git.
