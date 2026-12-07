# credhop

Switch the login credentials of [Claude Code](https://claude.com/claude-code),
[Codex](https://github.com/openai/codex) and the
[Antigravity CLI](https://antigravity.google) (`agy`) between saved profiles.

Works on Linux and Windows.

![credhop demo](demo/demo.gif)

## Install

```sh
cargo install --path .
```

## Usage

Log in with the tool as usual, then save the credentials as a profile:

```sh
claude          # log in as your work account
credhop save claude work

codex login     # log in as your personal account
credhop save codex personal

agy             # sign in (see "Antigravity CLI" below)
credhop save agy home
```

Switch, list and inspect:

```sh
credhop list                 # list saved profiles (* = logged in)
credhop use claude work      # switch Claude Code to "work"
credhop use codex personal   # switch Codex to "personal"
credhop use agy home         # switch the Antigravity CLI to "home"
credhop status               # show the current account of each tool
credhop rename claude work main
credhop remove codex personal
```

Profile names may contain letters, digits, `_` and `-`.

Check how much of the subscription usage limits is left, for every account
or for one:

```sh
credhop usage                # every account (agy only with CREDHOP_AGY_API=1)
credhop usage claude         # every Claude Code account
credhop usage claude work    # one account
```

```text
claude
  PROFILE   ACCOUNT            5H LEFT                  7D LEFT                 LOGIN
* work      alice@example.com  ████████··  77% (2h13m)  ██████····  59% (3d4h)  24d11h
  personal  bob@example.com    ██████████ 100%          █████████·  88% (5d1h)  6d2h
codex
  PROFILE   ACCOUNT            5H LEFT                 7D LEFT
* personal  carol@example.com  █████████·  90% (4h2m)  █████·····  45% (1d20h)
```

`*` marks the account you are logged in to. Each limit shows a bar of what is
left, the percentage, then the time until it resets in parentheses. On a
terminal, except on Windows, the bar is red at 10% or less, yellow up to 30%
and green above; set `NO_COLOR` to turn the colors off.

A Claude Code login has a time limit that refreshing the tokens does not
extend. `list` and `usage` show how long each login has left. Once a login
has expired, `usage` no longer asks the server about it: log in to the
account again and run `credhop save claude <name> --force`. `use` still
switches to a profile whose login has expired, with a warning: log in again
from there, and the next `use` or `logout` saves the new login to the
profile. Codex and agy do not record such a limit, so none is shown for them.

To add another account, log out with credhop first. It writes the current
tokens back to their profile, then deletes the live credentials so you can
log in to another account:

```sh
credhop logout claude        # current tokens are saved to "work"
claude                       # run /login as another account
credhop save claude team
```

`credhop logout` only deletes the local credentials; it does not revoke the
tokens.

## Antigravity CLI

agy keeps its login in the OS keyring; on Linux, that is the Secret Service
(such as GNOME Keyring), in an entry labeled
`Password for 'antigravity' on 'gemini'`. credhop switches that entry. If
the keyring is locked, credhop asks to unlock it, as agy does.

With `AGY_CLI_FORCE_FILE_TOKEN_STORAGE` set, agy uses
`~/.gemini/antigravity-cli/antigravity-oauth-token` instead. On Linux it
also uses that file where there is no D-Bus session bus, such as in a
container. credhop follows the same rules, so run it with the environment
you run agy with.

On Windows, credhop switches only the token file. Set
`AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` wherever you run agy, then sign in to
agy again. Until it is set, `save`, `use` and `logout` warn that switching
agy has no effect.

`usage` and `auto` are off for agy until you set `CREDHOP_AGY_API=1`. While
they are off, `credhop usage` leaves agy out, and `credhop usage agy` and
`credhop auto agy` fail without contacting Google. Set it only if you accept
what credhop then does: it calls Google's undocumented API the way agy does,
refreshing tokens with agy's OAuth client and sending the User-Agent
`antigravity/cli/<version>`, where `<version>` comes from `agy --version`
on your `PATH`. Google may change or block this at any time, and it may be
against Google's terms of service.

credhop does not ship agy's OAuth client, which it needs to refresh the
tokens of agy profiles. Set `CREDHOP_AGY_CLIENT_ID` and
`CREDHOP_AGY_CLIENT_SECRET` to the client ID and secret that agy ships in
its binary. Without them, `usage` and `auto` cannot read an agy profile
whose access token has expired. The account you are logged in to needs
neither, as credhop never refreshes its tokens.

agy has two groups of models, each with a 5-hour and a weekly limit:
`5h Gemini`, `7d Gemini`, `5h Claude and GPT` and `7d Claude and GPT`.
`auto agy` switches when any of them runs low, even in a group you do not
use. Google leaves out the Gemini limits for a User-Agent without a version,
so an outdated agy may lose them too; update agy if they are missing.

An agy access token lasts an hour, and credhop never refreshes the live one,
so the account you are logged in to shows `access token expired` unless agy
ran within the hour.

## Switching automatically

`credhop auto` switches a tool to another profile when the account you are
logged in to runs low:

```sh
credhop auto claude                  # check once
credhop auto claude --threshold 20   # switch at 20% left or less (default 10)
credhop auto claude --watch 5m       # keep checking every 5 minutes, until Ctrl-C
```

```text
claude 'work' is low: 5h 8% left (resets in 2h13m)  7d 59% left (resets in 3d4h)
'personal' has the most left: 5h 100% left  7d 88% left (resets in 5d1h)
Switched claude to 'personal' (bob@example.com). Running claude sessions switch to it on their next request.
```

It switches when any usage limit of the current account has the threshold
or less left. The target is the profile with the most left, comparing the
limit of each profile that has the least left. When no other profile has
more than the threshold left, it keeps the current account. Profiles whose
usage cannot be read, whose login has expired or that have no subscription
limits are skipped. The other profiles are only asked about once the current
account is low.

The current account must be saved as a profile. Without `--watch`, a check
that cannot read the usage of the current account exits with an error.

With `--watch`, the interval is a number and `s`, `m` or `h`, and at least
`1m`. Each line starts with the time in UTC. A check that fails is reported
and tried again after the interval. As with `usage`, the live credentials
are never refreshed, so the check fails while their access token is expired
and no tool is running to refresh it.

Running Codex and agy sessions need a restart after a switch (see
[Caveats](#caveats)), so `auto` suits Claude Code best.

## Tray (Linux)

`credhop tray` shows how much is left in the system tray, so you can check
without running `credhop usage`. It is not in the default build; build
credhop with the `tray` feature:

```sh
cargo install --path . --features tray
credhop tray                 # every tool (agy only with CREDHOP_AGY_API=1)
credhop tray claude          # Claude Code accounts only
```

The icon is a ring of the least left among the accounts you are logged in
to: red at 10% or less, yellow up to 30% and green above, as in
`credhop usage`, and grey while that is unknown. Its menu lists every
account, with a check at the one you are logged in to and a line for each
limit:

```text
Claude Code
✓ work · alice@example.com
    5h  ████████████████░░░░  77%  ·  2h13m
    7d  ████████████░░░░░░░░  59%  ·  3d4h
  personal · bob@example.com
    5h  ████████████████████ 100%
```

An error shows what happened; its submenu has the whole message. When a
limit of an account you are logged in to has 10% or less left, a
notification says so, once until the limit resets or recovers; set the
percentage with `--threshold`.

`credhop tray` runs until you choose Quit or press Ctrl-C, and only one runs
at a time. The [desktop widget](#desktop-widget-gnome) starts it by itself,
without the icon. To start it when you log in, create
`~/.config/autostart/credhop-tray.desktop`, with the full path to credhop if
it is not on the `PATH` of your desktop session:

```ini
[Desktop Entry]
Type=Application
Name=credhop tray
Exec=/home/alice/.cargo/bin/credhop tray
```

GNOME shows tray icons only with the AppIndicator extension (on Fedora, the
package `gnome-shell-extension-appindicator`, turned on in Extensions).
KDE Plasma shows them as they are. Without a tray, `credhop tray` waits, and
asks the servers nothing until one appears.

`credhop tray --no-icon` shows no icon: it only notifies and writes what
the desktop widget shows, needs no tray, and runs until Ctrl-C or SIGTERM.

The servers limit how often the usage may be asked for, Claude's per IP
address rather than per account. `credhop tray` asks about the accounts you
are logged in to every 5 minutes (`--interval`, at least `2m`), the others
every 30 minutes, and about one account per tool per minute at most. After
HTTP 429 it waits as long as `Retry-After` says, or else twice the interval
(10 minutes by default), then twice as long each time, up to an hour.
`credhop usage` and `credhop auto` count against the same limits, so avoid
running them often while the tray runs.

On GNOME, a profile name or account label with two or more `_` shows `__`
from the second one on.

## Desktop widget (GNOME)

<img src="demo/widget.png" alt="The credhop desktop widget in the top-right corner of a GNOME desktop" width="580">

The GNOME Shell extension in `gnome-extension/` shows on the desktop, on top
of the wallpaper and below every window, what `credhop tray` sees: every
account, with a bar for each limit, the percentage left and the time until
it resets, colored as in the tray. It needs GNOME Shell 51 and credhop built
with the `tray` feature:

```sh
cargo install --path . --features tray
```

Install the extension from the repository, then log out and in again: GNOME
on Wayland finds new extensions only at login.

```sh
gnome-extensions pack gnome-extension --force --out-dir /tmp
gnome-extensions install --force /tmp/credhop@mikoim.github.io.shell-extension.zip
# log out and in again
gnome-extensions enable credhop@mikoim.github.io
```

Do the same after updating credhop. In the extension's preferences (the
Extensions app, or `gnome-extensions prefs credhop@mikoim.github.io`),
choose the corner of the primary monitor, the margins, and the text size, in
percent of the desktop's: the bars and spacing grow with it.

While it is on, the widget runs `credhop tray --no-icon`, also while the
screen is locked, so that you need not start the tray yourself. The tray
writes what the widget shows to `$XDG_RUNTIME_DIR/credhop/widget.json` once
a minute; the widget itself asks no server and reads no credentials. If
credhop is not on the `PATH` of GNOME Shell, give its full path in the
preferences. When the tray stops, the widget shows why and starts it again a
minute later; what the tray prints goes to the journal.

To run `credhop tray` yourself instead, for example with its icon, turn off
"Run credhop tray" in the preferences. The widget shows what any
`credhop tray` writes. When none is running, the widget says so. When the
tray stops writing, because it was killed or, with the icon, waits for a
tray, the widget dims after 3 minutes and shows when the data was written.

The widget draws itself in a part of GNOME Shell that is not meant for
extensions, so a later GNOME may break it. It then shows nothing and logs an
error to the journal.

## JSON output

For scripts, `list`, `status` and `usage` print JSON with `--json`: an array
with one object per account.

```sh
credhop usage claude work --json
```

```json
[
  {
    "tool": "claude",
    "name": "work",
    "account": "alice@example.com",
    "live": true,
    "windows": [
      {
        "label": "5h",
        "used_percent": 23.0,
        "resets_at": "2026-11-12T08:00:00Z"
      }
    ],
    "login_expires_at": "2026-12-06T10:00:00Z",
    "error": null
  }
]
```

| Command | Fields |
|---|---|
| `list` | `tool`, `name`, `account`, `live`, `login_expires_at` |
| `status` | `tool`, `logged_in`, `profile`, `account` (one object per tool) |
| `usage` | `tool`, `name`, `account`, `live`, `windows`, `login_expires_at`, `error` |

Times are in UTC and unknown values are `null`. `live` is whether you are
logged in to the account, and `name` or `profile` is `null` for an account
that is not saved. In `usage`, `windows` is empty for an account without
subscription limits, and `null` when the limits could not be read, with the
reason in `error`. As without `--json`, `usage` exits with an error when it
could not get the usage of an account.

## Shell completion

Commands, tools and saved profile names are completed in bash, zsh, fish and PowerShell.

```sh
# bash: add to ~/.bashrc
source <(credhop completions bash)

# zsh: add to ~/.zshrc, after compinit
source <(credhop completions zsh)

# fish
credhop completions fish > ~/.config/fish/completions/credhop.fish
```

```powershell
# PowerShell: add to $PROFILE
credhop completions powershell | Out-String | Invoke-Expression
```

PowerShell completion is supported on the latest PowerShell 7. It also works
on Windows PowerShell 5.1 and older PowerShell 7 releases, with known minor
issues: for example, a quoted empty argument such as `''` can shift the
position being completed.

## How it works

| Tool | Live credentials |
|---|---|
| Claude Code | `~/.claude/.credentials.json` and the `oauthAccount` key of `~/.claude.json` |
| Codex | `~/.codex/auth.json` |
| Antigravity CLI | the Secret Service entry `Password for 'antigravity' on 'gemini'` (Linux), or `~/.gemini/antigravity-cli/antigravity-oauth-token` (see [Antigravity CLI](#antigravity-cli)) |

On Windows, `~` is `%USERPROFILE%`.

Profiles are stored in a private directory. They are not encrypted.

| OS | Profiles | Protection |
|---|---|---|
| Linux | `$XDG_DATA_HOME/credhop` (default `~/.local/share/credhop`) | `0600` permissions, like the original files |
| Windows | `%LOCALAPPDATA%\credhop` | the ACL inherited from your user profile, like the original files |

OAuth tokens are refreshed while a tool runs. Before switching, `credhop use`
writes the current live credentials back to the profile of the same account,
so saved profiles stay valid. If the live credentials belong to an account
that is not saved, `use` stops; save it first or pass `--force` to discard it.

The tools refresh tokens and write these files while they run, so `save`,
`use` and `logout` take the same locks the tools take, waiting up to 10
seconds for a tool to finish:

| Tool | Locks |
|---|---|
| Claude Code | `~/.claude/.oauth_refresh.lock`, `~/.claude.lock` and `~/.claude.json.lock` (directories) |
| Codex | `~/.codex/auth.lock` (taken by Codex 0.166 and later) |
| Antigravity CLI | none: agy takes no lock on its login |

If the live tokens are those of one saved account but the account info next
to them is another's, `save`, `use` and `logout` stop and say how to restore
the profile.

`credhop usage` and `credhop tray` ask the servers the tools use:
`api.anthropic.com` and `platform.claude.com` for Claude Code,
`chatgpt.com` and `auth.openai.com` for Codex, and, once
`CREDHOP_AGY_API=1` allows it, `daily-cloudcode-pa.googleapis.com` and
`oauth2.googleapis.com` for agy.
When the access token of a saved profile has expired, they refresh the
tokens and save them back to the profile, as the tools do. They never
refresh the live credentials of the account you are logged in to; if they
have expired, start the tool once.

## Caveats

- Running Claude Code sessions switch accounts with their next request, in
  the middle of a conversation. Quit them first if a conversation must stay
  with the old account.
- Codex keeps the account it started with. Its TUI also starts an app-server
  daemon that keeps running after the TUI exits. After switching Codex, run
  `codex app-server daemon stop` and restart running Codex sessions; the TUI
  starts the daemon again.
- A running agy may keep its old tokens and write them back when it
  refreshes them, undoing the switch. Restart running agy sessions after
  switching.
- On Windows, switching fails while a running tool has a credential file open.
- `CLAUDE_CONFIG_DIR` and `CODEX_HOME` are not supported.
- For Codex, only the default `cli_auth_credentials_store = "file"` is
  supported; credentials kept in the OS keyring are not found.
- For agy, the OS keyring is supported on Linux only. agy may also fall
  back to its token file by itself, for example for an hour after the
  keyring timed out, while credhop keeps switching the keyring; set
  `AGY_CLI_FORCE_FILE_TOKEN_STORAGE` to keep both on the file. agy support
  has been tried on Linux only, with the oo7 Secret Service.
- credhop replaces files atomically, so a symlinked `~/.claude.json`,
  `~/.claude/.credentials.json`, `~/.codex/auth.json` or
  `~/.gemini/antigravity-cli/antigravity-oauth-token` becomes a regular file.
- The endpoints `credhop usage` calls and the locks of the tools are
  undocumented and may change without notice.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
