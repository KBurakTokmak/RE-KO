# Accounts, passwords and server faction

Login F3 parses the complete length-prefixed username/password packet and rejects
truncated, trailing, empty or invalid input before registration. Account names
are case-insensitive ASCII letters/digits/underscore, up to 32 bytes; passwords
are case-sensitive, 1..28 bytes with no embedded NUL. The first accepted login
registers a password. Later attempts must verify it; wrong credentials receive
native failure 3.

The native client never sends the typed password at login: it encodes every four
characters into seven base-36 characters (`auth::native_form`), so the 28-byte
limit is 16 typed characters. The stored hash is of that encoded text. Code that
starts from a typed password (the admin tool) must encode it first.

`account_passwords` stores a salted Argon2id PHC hash, never the plaintext
password. Random salts and verification use the
[RustCrypto Argon2 API](https://docs.rs/argon2/0.5.3/argon2/).
Hash work runs off the async executor with four concurrent jobs, outside the
gameplay database lock. Registration inserts transactionally without replacing
another first login's password; a race verifies the winning registration.

Existing accounts had no password to migrate. Their first successful login
after this update sets one, preserving characters and their existing faction.
There is no default/reset password and no automatic password overwrite.
Login and game credential packets are excluded from hex captures. Username
association is issued only after successful verification, and a failed/new
login attempt clears stale pending association for that IP.

## Account bans

`account_bans` holds operator bans (`op ban`, see
[chat commands](admin-commands.md)), each permanent or with an expiry.
Known 1453 server behavior marks a banned account with authority 255; its login
server answers `LS_LOGIN` with result 4 (`AUTH_BANNED`) and its game server
disconnects a banned account at character selection. RE-KO sends
`F3 04` only after the password verifies, so the reply does not reveal a ban
to someone without the password. The native 1453 client handles result 4 like
Open-KO's 1298 client: a "Connection failed." box with text 2916 ("Server is
undergoing maintenance"); it never shows text 2907 ("Your account is currently
blocked") for a login result. A ban issued after `LS_LOGIN`, or a direct
`WIZ_LOGIN` (`0x01`), gets the usual game login failure `01 FF`. A session that
was on the selection screen when banned gets the refusal `04 00`. A ban lookup
error refuses the login.

## Nation selection

`account_server_nations` keys the choice by account/server ID, with Karus 1 or
El Morad 2. The currently supported logical server is 1; the project still has
one advertised server. No membership means unselected 0: game login replies
`01 00`, which opens the native nation-choice screen. Selection 05 persists
the first choice; same-choice retries succeed, opposite-choice retries fail.
Character creation rejects an unselected or mismatched race/faction. The choice
remains fixed even if the roster becomes empty.

Startup preserves existing characters' faction by adding only missing server
memberships inferred from their race. Empty legacy accounts must choose instead
of inheriting the old default Karus value. Completed choices are never reset.
The legacy lobby_accounts.nation field is kept synchronized for offline tools;
the new membership is authoritative for the client flow.

Source evidence: supplied 1453 LogInServer/LoginSession.cpp defines login
success 1/invalid 3 and the 28-byte password limit; GameServer/DatabaseThread.cpp
ReqAccountLogIn/ReqSelectNation return nation 0/1/2 or failure FF. Open-KO
VersionManager/User.cpp LogInReq and client GameProcLogIn_1298.cpp
MsgRecv_GameServerLogIn corroborate this. First-login registration is the
owner's requested policy, not copied SQL/ODBC account provisioning.

The game handoff supports direct native `WIZ_LOGIN` (`0x01`) credential verification. Native 1453
`MsgSend_GameServerLogIn` (`0x0075E890`) sends `0x01`, u16-length account and
password strings, a u16 field and a u8-length token string. Direct `0x01`
verification checks existing `account_passwords` entries off the async executor
and never auto-registers new accounts on the game port; this allows returning to
character selection from the in-game exit menu without reconnecting to the login
server. A successful game login holds an exclusive account lease, starting with
game login and lasting until the game connection closes. A second connection for
the same account receives the existing game login failure response (`01 FF`).
The first connection keeps its session.
TCP keepalive probes detect dead game connections so a lost network link can
release its account lease without restarting the server. On Windows, Linux and
macOS the settings are 60 seconds idle, 10 seconds between probes and five
unanswered probes. Healthy idle connections retain their leases.
Binding: the native client re-sends account and password in every `0x01`, so
that verified pair is the binding and works for any number of clients behind
one IP. A failed credentialed `0x01` never falls back to the IP association;
only a bare `0x01` without credentials (not sent by the native client) uses the
one-time, unambiguous same-IP association. The u8-length token string is not
verified (its origin is unknown; known 1453 servers do not issue one).

Duplicate login is a server-side takeover. Known 1453/Open-KO servers answer
`F3 05` (game IP, port, account) and the client then sends `WIZ_KICKOUT` and
re-logs in, but the native client cannot complete that: its `LS_LOGIN` result-5
handler first assigns empty strings to both its stored account and password
buffers and only then reads the account from the packet. The kick sender
(connect to the given IP and port, send `0x51` + u16 length + account, wait about
two seconds, close) is followed by a fresh login-server connection that sends
only the `F2` key exchange; the `F2` reply handler calls the `F3` sender, which
returns without sending when the stored account or password is empty. The
client therefore resets the login socket and reports a disconnect, and the
player must retype the password. RE-KO instead verifies the password (and ban
status), asks the live game connection of that account to save and close
through the normal disconnect path, waits up to 10 seconds for its lease to be
released and then continues as an ordinary successful login; if the old session
does not close in time the login fails with the generic result 6. A wrong
password never disturbs the running session. The native client therefore never
sees the "already connected" dialog, and `WIZ_KICKOUT` is not handled. A direct
duplicate `0x01` is still refused with `01 FF`.

Password recovery and stronger transport remain separate work.
Passwords now validate, but the legacy protocol is not modern secure internet
transport. Keep the server on trusted development/LAN networks.
The server-list handoff automatically uses the local IPv4 of each accepted login
socket. Localhost/LAN/VPN connections therefore receive the address they connected
to, preserving the current IP-based login/game association. `REKO_ADVERTISE_IP` or
starter `-AdvertiseIp` optionally forces a host address for NAT/proxy setups; there
is no interface scan or startup prompt. See [setup](../setup.md).

## Character deletion

`WIZ_DEL_CHAR` (`03`, slot u8, name u16+bytes, confirmation u16+bytes) from the
select screen deletes the named character of that slot. The supplied 1453
server checks the confirmation string in its database; RE-KO accounts have no
ID number, so it must equal the account password, typed as it is or in the
login's encoded form. Clan chiefs are refused
(native text 1515: disband first), as are characters online or already selected
on the connection. One transaction removes every table keyed by account and
slot (inventory, equipment, skills, buffs, quests, wallet, skillbar, rewards,
binds, grant markers) and the clan membership. Success answers `03 01 slot`
and the client clears that slot; every refusal answers `03 00 FF`. The account
nation stays locked.

## Appearance change (not reachable)

Known 1453 server behavior defines `WIZ_CHANGE_HAIR` (`0x89`: sub-opcode u8,
name u16+bytes, face u8, hair u8) as a select-screen update of face and hair,
but the native 1453 client cannot use it. No procedure dispatches `0x89`: the
base handler (`0075DE20`) covers 01/04/2B/46/72/FE, the select/create handler
(`006E5412`) 02/03/0C/42/53/65/6E, the game handler (`0069BC50`) only 06..81,
and the login, nation and remaining procedures use F2..F6, 05, 10/35/62. No
code writes `0x89` as a packet opcode, the client UI has hair/face buttons only
in the creation screens, and the 1453 item table has no appearance voucher.
RE-KO therefore implements no `0x89` handler; unknown opcodes stay ignored.

## Name, nation, gender and job change (CHAR-02)

Evidence per service (native client, 1453 item table, known 1453 server):

| Service | Client UI/texts | 1453 item | Status |
| --- | --- | --- | --- |
| Name (`WIZ_NAME_CHANGE` 0x6E) | Yes: server sub 1 opens an ID dialog (text 7619), 2 refuses (7620), 3 confirms (7621), 4 clan (7670); client sub 0 sends `u16 len + name`, 1..20 alphanumerics, confirm text 7622 | Name Change Scroll 800032000 (no effect skill) | Implemented |
| Nation | None: no dialog, no text, no opcode | Nation Transfer 800016000 (no effect skill) | Not reachable |
| Gender | None | None (known server id 800560000 is absent from the table) | Not reachable |
| Job | None | Only quest marker 900006000, consumed by quest scripts | Not reachable |

The native client only activates items that carry an effect skill (the inventory
and hotbar look up the item's first effect id in the skill table), and the client
image holds no scroll item ids. The Name Change Scroll has no effect skill, so
the native client cannot open the dialog from the item; known 1453 servers open
it from a script. RE-KO opens the same native dialog with `cmd rename` (see [player commands](../player_commands.md)) while a scroll
is owned. The request is refused (`6E 02`) for empty, over-long or non-alphanumeric
names (the client also rejects `_`) and for names already used by any character
(case-insensitive); `6E 04` when in a clan. Success renames the character,
repoints friend-list entries, consumes one scroll in one SQLite transaction,
sends the new count, `6E 03`, re-announces the player to observers and then
closes the session: monster credit, loot ownership and event state are keyed by
the live name and rebuild on the next login. Renaming is allowed only in
Moradon or a home town, while no Border Defence War runs, and with no event
reward waiting. The king is stored by account and slot (see [king](king.md)), so a rename
does not lose the crown and the known king refusal is not applied.

Nation transfer, gender change and job change have no native client path; the
permanent server faction stays locked and no handler is implemented. Job change
and gender change also lack any consumable in the 1453 table.
