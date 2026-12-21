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

## Talking to bots

Not commands: server bots (hunters, natural bots) react to a few plain chat
lines, and the chat itself is delivered as usual. Phrases are exact (ignoring
case, spacing and a trailing `?`, `!` or `.`), so ordinary sentences are never
swallowed.

| Phrase | Channel | Effect |
| --- | --- | --- |
| `add`, `add pls`, `add plz`, `add please`, `add me`, `add party`, `add pt`, `pls add`, `plz add`, `pt`, `pt pls`, `pt plz`, `party`, `party pls`, `party plz`, `party please` | All chat | A bot party within 30 m with room invites you; with none about as near, a nearby solo bot invites you and forms a party with you when you accept; a full party with a non-leader bot of your class sends that bot out for 30 s (`making room for you`) and invites you (it goes back if you do not join), otherwise it says `party full`; when every hunting bot near you is too far from your level (more than 8 levels and outside 2/3–3/2 of yours), one says `level too low` (or `level too high`). Asking again (after declining) gets an invitation from the next nearby party or solo bot, and after the last one the first again. Bots of both nations party together only in Moradon |
| `sw pls` | Party chat | A rogue of the party casts Swift on you |
| `444`, `44`, `tp`, `tp pls`, `tptp` | Party chat | A mage of the party summons you |
| `buff ac`, `++ac`, `+++`, `buff pls` | Party chat | The party's priest buffs your HP, defence and resistance |

Bots in a party with you stay and hunt with you, other free bots join the party
as they come to your spot, and bots always pick up their own share of the loot
(no clicking needed). Details: [social](re/social.md).
