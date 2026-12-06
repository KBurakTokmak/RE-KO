# Player commands

Commands every player can use. Type them in **All** chat, starting with `cmd`,
for example `cmd donate 100`. Without the prefix the text is ordinary chat, so
chatting never triggers a command. `cmd` alone (or an unknown command) shows the
list. `/town` is also the client's own command; the other commands are not
client commands, and the original client keeps unknown slash commands to
itself, so use the `cmd` form. Admin commands are in
[chat commands](re/admin-commands.md).

| Command | Usage | Description |
| --- | --- | --- |
| `autoloot` | `cmd autoloot [on\|off]` | Automatic loot pickup within range (off at login) |
| `quests` | `cmd quests [page]` | List active quests |
| `quest` | `cmd quest <id>` | Show one quest's description and counters |
| `questcancel` | `cmd questcancel <id>` | Abandon an active quest |
| `town` | `cmd town` or `/town` | Return to the zone's town start |
| `rename` | `cmd rename` | Open the native name dialog (needs a Name Change Scroll, no clan) |
| `donate` | `cmd donate <NP>` | Donate NP to the Knights clan fund; at least 1000 NP must remain, monthly NP is unchanged (see [social](re/social.md)) |
| `donations` | `cmd donations` | Clan fund, contribution method and each member's donated NP (top 10) |
| `clancontribution` | `cmd clancontribution [on\|off]` | Show, or (chief only) switch, the automatic NP contribution of members' gains |
| `bdw` | `cmd bdw` (or `+bdw`) | Join or leave the Border Defence War queue while sign-up is open |
