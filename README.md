# perch 🦊

[![CI](https://github.com/RedFoxxo/perch/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/RedFoxxo/perch/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/RedFoxxo/perch)](https://github.com/RedFoxxo/perch/releases/latest)
[![MCP Registry](https://img.shields.io/badge/MCP_Registry-io.github.RedFoxxo%2Fperch-blue)](https://registry.modelcontextprotocol.io/v0/servers?search=io.github.RedFoxxo/perch)
[![Platforms](https://img.shields.io/badge/platforms-Linux%20%7C%20Windows%20%7C%20macOS-lightgrey)](#-install)
[![License: MIT](https://img.shields.io/github/license/RedFoxxo/perch)](LICENSE)

[![perch MCP server](https://glama.ai/mcp/servers/RedFoxxo/perch/badges/card.svg)](https://glama.ai/mcp/servers/RedFoxxo/perch)

A token-lean [MCP](https://modelcontextprotocol.io) server for desktop
control. Your AI assistant sees and uses the apps on your Linux, Windows or
macOS desktop with five compact tools: windows and their buttons, fields and text as
short lines, pictures only on demand.

perch does no desktop work itself. On Linux it drives
[computer-use-linux](https://github.com/agent-sh/computer-use-linux)
(accessibility trees, screenshots, Wayland and X11 input, window targeting on
GNOME, KDE, Hyprland, Sway and others). On Windows it drives the Windows
runtime of [open-computer-use](https://github.com/opensymph/open-computer-use)
(UI Automation, window messages, window capture), and on macOS its macOS app
(Accessibility, window capture, events posted to one app).

Releases are listed in [CHANGELOG.md](CHANGELOG.md).

## ✨ Why perch

- 🤏 **Small in the context.** Five tools in 4.9 KB (~1,200 tokens) on every
  request, and no server instructions. Measured on the file manager Thunar
  against computer-use-linux 0.7.53 (the sizes shift a little between versions):

  | | computer-use-linux | perch |
  |---|---|---|
  | Tool list | 19 tools, 67.8 KB | 5 tools, 4.9 KB |
  | Server instructions | 7.6 KB | none |
  | One window's tree | 31.5 KB | 1.1 KB |

- 📝 **Text first.** A window is one line per element,
  `[e34 button "Save" disabled]`, and the assistant acts on `e34`. Screenshots
  are for apps that show nothing to accessibility.
- 🙈 **Your screen stays yours where it can.** Element clicks run in the
  background. On Hyprland, Windows and macOS, keys, typing and window
  screenshots do too. A step that would show a window needs an explicit `focus` step.
- 🛑 **Refuses instead of guessing.** A window id that now belongs to another
  app, a point outside the screenshot, keys after the focus moved: nothing is
  sent, and the answer says how to go on.
- 🪶 **One small program.** No Node.js or other runtime; about 4 MB of memory.
- 🔐 **Simple permissions.** Every tool name starts with `read_` or `act_`, so
  one rule per tier covers them all.

## 🚀 Quick start

1. 📦 **Install perch:** Linux and macOS
   `curl -fsSL https://raw.githubusercontent.com/RedFoxxo/perch/main/install.sh | sh`,
   Windows (PowerShell)
   `irm https://raw.githubusercontent.com/RedFoxxo/perch/main/install.ps1 | iex`.
2. 🔌 **Connect your client:** for Claude Code, run the command under
   [Claude Code](#claude-code). Other clients are listed under
   [Connect your client](#-connect-your-client).
3. 🩺 **Check the desktop:** ask your assistant "can you control my desktop?".
   `read_status` says what works and how to fix what doesn't
   ([Requirements](#-requirements)).

Then ask it "which windows are open?" or "press Save in the editor".

## 📦 Install

| Way | For |
|---|---|
| [Install script](#install-script) | Linux, macOS, Windows: the usual way |
| [Claude Desktop bundle](#claude-desktop) | Claude Desktop on Windows, nothing else to install |
| [By hand](#by-hand) | Downloading the file yourself |
| [From source](#from-source-or-docker) | Rust users, or a Docker image |

### Install script

```sh
# Linux and macOS
curl -fsSL https://raw.githubusercontent.com/RedFoxxo/perch/main/install.sh | sh
```

```powershell
# Windows, in PowerShell
irm https://raw.githubusercontent.com/RedFoxxo/perch/main/install.ps1 | iex
```

The script downloads the file for your system from the
[latest release](https://github.com/RedFoxxo/perch/releases/latest), checks it
against the release's `SHA256SUMS`, and installs `perch` in `~/.local/bin`
(Windows: `%LOCALAPPDATA%\Programs\perch`). If that folder isn't on your
`PATH`, it adds it: log out and back in (Windows: open a new terminal), then
check with `perch --version`.

It then runs `perch fetch`, which downloads
[the desktop program](#-the-desktop-program-perch-downloads) perch drives.

🔄 **Update:** run the same line again.

⚙️ **Options**, set for the script:

| Variable | Effect |
|---|---|
| `PERCH_VERSION` | Install a given release, e.g. `PERCH_VERSION=2.0.0` |
| `PERCH_INSTALL_DIR` | Install into another folder |
| `PERCH_NO_MODIFY_PATH=1` | Leave your `PATH` alone |

For example `curl -fsSL …/install.sh | PERCH_VERSION=2.0.0 sh`, or in
PowerShell `$env:PERCH_VERSION = '2.0.0'` before `irm … | iex`.

### Claude Desktop

Download `perch.mcpb` from the
[latest release](https://github.com/RedFoxxo/perch/releases/latest) and open
it, or drag it into **Settings → Extensions**. Claude Desktop runs perch from
the bundle. The bundle is for Windows (and Linux hosts that take bundles).

### By hand

Download the file for your system from the
[latest release](https://github.com/RedFoxxo/perch/releases/latest) into a
folder on your `PATH` and rename it to `perch` (`perch.exe` on Windows):

| System | File |
|---|---|
| 🐧 Linux x64 | `perch-linux-x64` |
| 🐧 Linux arm64 | `perch-linux-arm64` |
| 🍎 macOS Apple silicon | `perch-macos-arm64` |
| 🍎 macOS Intel | `perch-macos-x64` |
| 🪟 Windows x64, also Windows on ARM | `perch-windows-x64.exe` |

On Linux and macOS, make it executable: `chmod +x perch`.

Release files carry a GitHub build attestation: check one with
`gh attestation verify perch-linux-x64 --repo RedFoxxo/perch` (the file you
downloaded). The installer scripts check files against the release's
`SHA256SUMS`, which catches a damaged download; the attestation also proves
the file was built by this repository's release workflow.

### From source or Docker

- 🦀 With Rust: `cargo install perch-mcp --locked` (the crate is `perch-mcp`;
  the program is `perch`), or
  `cargo install --git https://github.com/RedFoxxo/perch --tag v2.4.1 --locked`.
- 🐳 Docker: `docker build -t perch .` in a clone. The image lists the tools,
  which is what MCP directories need; to control a desktop, install perch in
  that desktop's session.

### 📥 The desktop program perch downloads

perch names one version of the program it drives and downloads it from that
project's GitHub release, the first time a tool needs it (or when you run
`perch fetch`). Each file is checked against a SHA-256 written in perch before
it is used.

| System | Program | Download | Kept in |
|---|---|---|---|
| 🐧 Linux | computer-use-linux 0.7.72 | 19 MB | `~/.local/share/perch` (or `$XDG_DATA_HOME/perch`) |
| 🪟 Windows | open-computer-use 1.3.0 | 9 MB | `%LOCALAPPDATA%\perch` |
| 🍎 macOS | open-computer-use 1.3.0 (its signed, notarized app, kept whole) | 9 MB | `~/.local/share/perch` |

A new perch release may name a newer version: perch then removes the old
version's folder after it has downloaded the new one. On Linux and macOS
the folder must belong to you (perch refuses to run programs from another
user's folder and removes group and world write access from yours), and on
Linux perch checks the program's SHA-256 again before it first starts it.

## 🧩 Requirements

- 🐧 **Linux:** x64 or arm64 with glibc (the builds computer-use-linux
  ships), in a desktop session. Accessibility on, and an input backend, as
  computer-use-linux's
  [quick start](https://github.com/agent-sh/computer-use-linux#quick-start)
  describes.
- 🐧 **GNOME on Wayland:** computer-use-linux lists and focuses windows
  through a small Shell extension. Install it with the version perch runs,
  then log out and back in:

  ```sh
  perch setup-window-targeting
  ```

  Since computer-use-linux 0.7.69 the extension answers only programs whose
  name starts with `computer-use-linux` (perch's own do). Run the command
  again after a perch update that moves to a newer version, and do not run it
  with an older copy of the program: that overwrites the extension without
  the check. `perch doctor` cannot tell an older extension from the current one.

- 🪟 **Windows:** nothing else to install. Run perch in the signed-in desktop
  session, not over SSH or as a service.
- 🍎 **macOS:** the app perch drives, Open Computer Use, needs two
  permissions. They belong to that app, not to perch or your terminal; see
  [Allowing Open Computer Use on macOS](#-allowing-open-computer-use-on-macos).

`read_status` tells what is missing on a desktop, and how to fix it.

### 🍎 Allowing Open Computer Use on macOS

macOS lets an app read and use other apps' windows only with
**Accessibility**, and see them only with **Screen & System Audio
Recording**. These lists show only apps that asked, and Open Computer Use
never asks on its own, so you add it yourself:

1. Run `perch fix --all` in a terminal. It downloads the app if needed,
   opens System Settings at **Accessibility**, and shows **Open Computer
   Use** in a Finder window next to it.
2. **Drag Open Computer Use from Finder into the list** and turn it on.
   macOS asks for your password or Touch ID.
3. perch then does the same for **Screen & System Audio Recording**: drag it
   in, turn it on. If macOS offers to quit and reopen it, either answer is
   fine.
4. perch prints `✔ the desktop setup is ready`. Restart your MCP client.

Without `perch fix`: in System Settings › Privacy & Security, open each list,
click **+**, press ⌘⇧G, enter
`~/.local/share/perch/open-computer-use-1.3.0/` and pick **Open Computer
Use**. `perch doctor` checks both without asking for anything. To take them
back, turn it off in both lists, or remove it with **−**.

### 🩺 Checking and fixing a desktop (Linux, macOS)

```sh
perch doctor               # what is missing, and how each item gets fixed
perch doctor --json        # the same as one JSON object, for installers
perch fix <id>             # fix one problem doctor listed
perch fix --all            # fix everything perch can; add --optional for OCR
perch fix --undo           # accessibility and the GNOME extension back off, no /dev/uinput access
```

`perch doctor` prints one line per problem (`✘ problem: how to fix`, or
`✔ the desktop setup is ready`) and exits 1 while something that is not
optional is missing. Run it in a terminal on the desktop: over SSH it checks
nothing and says so. On Windows it reports no problems.

| Id | Problem | `perch fix` |
|---|---|---|
| `accessibility` | Accessibility is off | Turns it on; restart the apps afterwards |
| `gsettings` | gsettings is missing | By hand |
| `gnome-extension` | GNOME on Wayland: the window extension is not set up | Runs `perch setup-window-targeting`; log out and back in afterwards |
| `gnome-extension-login` | The extension waits for your next login | By hand: log out and back in |
| `packages` | `xdotool` (X11), `wtype`, `hyprctl` or `grim` (Hyprland, Sway and other wlroots desktops) not found | Installs them with pacman, apt or dnf |
| `grim-version` | Hyprland: grim is older than 1.5 | By hand |
| `uinput` | wlroots desktops: no access to `/dev/uinput` (the mouse) | Adds a udev rule and loads the module. The rule lets every program of the logged-in user write to `/dev/uinput`, i.e. send input anywhere on the desktop; it stays after perch is gone unless you run `perch fix --undo` |
| `tesseract` | Optional: no OCR for apps that show no buttons | Installs it |
| `blocked` | The desktop program reports another blocker (what `read_status` shows) | By hand |
| `desktop-program` | The desktop program could not check the desktop | By hand |
| `macos-app` | macOS: Open Computer Use is not downloaded yet | Downloads it (`perch fetch`) |
| `macos-accessibility` | macOS: Open Computer Use may not use Accessibility | Opens its guide and waits until you allow it |
| `macos-screen-recording` | macOS: Open Computer Use may not record the screen | The same guide |

Installing packages and `/dev/uinput` need administrator rights. perch never
reads a password: it runs sudo when sudo needs none or you are in a terminal,
and otherwise pkexec, which shows the system's password dialog. In a
container on Hyprland the `/dev/uinput` step runs on the host, through that
dialog. Where none of these is possible, doctor prints the command to run by
hand instead.

`perch doctor --json` prints
`{ "problems": [{ "id", "problem", "optional", "pending", "fix" }] }`, where
`fix` is `{ "run": ["perch", "fix", "<id>"], "say": "what it does" }` (with
`"needs": "password"` when it takes administrator rights) or
`{ "manual": "what to do by hand" }`. `pending` problems are fixed and wait
for a new login. Without a desktop session it adds `"skipped"` with the
reason. It exits 0 whenever the check ran.

## ⚙️ Settings

perch needs no settings. These environment variables change what it does:

| Variable | Default | Effect |
|---|---|---|
| `PERCH_HOME` | see [above](#-the-desktop-program-perch-downloads) | Folder for the downloaded desktop program |
| `COMPUTER_USE_LINUX_BIN` | perch's download | Linux: run this computer-use-linux instead; perch then downloads nothing |
| `COMPUTER_USE_LINUX_HYPRLAND_BACKGROUND` | `1` | Hyprland: keys and window screenshots without focusing the window. `0` turns it off |
| `COMPUTER_USE_LINUX_AGENT_NAME` | the client's name | Linux: the name computer-use-linux shows on screen while it acts |

Other `COMPUTER_USE_LINUX_*` variables pass through to computer-use-linux
unchanged. On Windows, perch starts the runtime with
`__COMPAT_LAYER=HighDpiAware` unless you set that variable, so window
positions and UI Automation coordinates are both in pixels on scaled displays.

## 🔌 Connect your client

### Claude Code

Register perch once for all your projects:

```sh
claude mcp add --scope user perch -- perch
```

Then add the permission rules to `~/.claude/settings.json`:

```json
{
  "permissions": {
    "allow": ["mcp__perch__read_*"],
    "ask": ["mcp__perch__act_*"]
  }
}
```

Claude Code names MCP tools `mcp__<server>__<tool>`, so the server name must
be `perch` for these rules to match. Check the connection with
`claude mcp get perch`, or `/mcp` inside a session.

### opencode

Add the server and the permission rules to `opencode.json` (global:
`~/.config/opencode/opencode.json`):

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "perch": { "type": "local", "command": ["perch"] }
    }
  },
  "permissions": [
    { "action": "perch_read_*", "resource": "*", "effect": "allow" },
    { "action": "perch_act_*", "resource": "*", "effect": "ask" }
  ]
}
```

opencode names MCP tools `<server>_<tool>`, so the server name must be `perch`
for these rules to match (`read_windows` becomes `perch_read_windows`).
Restart opencode after changing the file; `opencode mcp list` shows whether it
connected.

### Other MCP clients

Any client that starts local (stdio) servers works. Most accept an
`mcpServers` block like this one (Cursor, ...):

```json
{
  "mcpServers": {
    "perch": { "command": "perch" }
  }
}
```

## 🧰 Tools

### 🔐 Permission tiers

Tool names start with their tier, so client approval rules can allow looking
and ask before acting:

| Tier | What it does | Suggested rule |
|---|---|---|
| `read_` | Looks: windows, elements, screenshots, status | allow |
| `act_` | Clicks, types and moves things in a window | ask |

`read_screenshot` of a window brings that window to the front outside Hyprland,
Windows and macOS, so perch does not mark it read-only for the client.

### 📚 Tool list

Your client sends every listed tool to the model with each request: 5 tools,
about 4,900 characters (~1,200 tokens).

| Tool | What it does |
|---|---|
| `read_windows` | Open windows: id, app, title, focus, workspace |
| `read_window` | A window's buttons, fields and text as compact lines: `[e34 button "Save" disabled]` |
| `read_screenshot` | A picture of one window (or the screen), or a new PNG file |
| `read_status` | Whether accessibility, input and the window list work, and what blocks them |
| `act_window` | Steps in one window: click, type, key, set, action, scroll, drag, focus, wait, wait_for, expect |

### 📏 Rules perch follows

- 🏷️ **e-refs.** `read_window` lists elements as `e34`; `act_window` turns
  them into the desktop program's element index and snapshot. A new
  `read_window` replaces them.
- 📐 **Screenshot pixels.** `[x, y]` in `act_window` are pixels of the
  window's last `read_screenshot`; perch converts them, and refuses points
  outside that image.
- 🙈 **Background first.** Clicking an element whose primary action is click,
  press or toggle (Windows: invoke, select or toggle; macOS: press) runs that action without
  focusing the window. Other elements (a table cell that expands or edits) are
  refused with their action names, to use as an `action` step. Mouse steps
  need an explicit `focus` step, and keys for the focused window are refused
  if the focus moved.
- ⏳ **Wait and check.** `{ "wait_for": "button \"Save\"" }` re-reads the
  window's tree inside perch (nothing is sent to the model) until an element
  with that role and text shows, then runs the next step; `gone: button
  "Save"` waits for it to disappear; `timeout` (ms) defaults to 3000.
  `{ "expect": ... }` checks once. A miss stops the call: `2 failed wait_for
  button "Save": not found after 3000 ms; the window shows: [e1 frame …] …`.
  Role is the start of the element's line, text any part of it (case ignored);
  a bare `Save` matches any line with it. The timeouts count toward the 30 s of
  waits per call. A wait reads the tree without showing it, so afterwards an
  e-ref works only while it is still the element you saw (its state may
  have changed) and is refused otherwise, until a tree
  is in an answer again. The tree after the call still says what changed since
  the one you saw. Works on Linux, Windows and macOS; a cancelled call stops reading.
- ♻️ **Reused window ids.** If a window closed and another app got its id,
  `act_window` refuses instead of acting in the wrong app.
- 🤐 **Typed text is never echoed** in answers. Long text and field values in
  trees are cut at 1,000 characters.
- 1️⃣ **One call at a time.** Calls share one desktop and one pointer, so
  perch runs them in the order they arrive.

## ⚠️ Limitations

- **macOS, element refs:** the app numbers a window's elements anew every
  time it looks at the window, and it looks after every step. perch finds the
  element an `eN` named in the new numbering by its line and its parents' (a
  changed value is fine), and refuses the step, asking for a new
  `read_window`, when it is gone or another element like it came or went.
- **macOS, shorter trees:** lines leave out developer identifiers when the
  element has a name, help that repeats the title, icons and grouping
  elements without a name, and links' query strings
  (`[Docs](example.com/a/b?…)`).
- **macOS, background input:** element clicks press the element through
  Accessibility, and keys and typing are posted to the window's app, all
  without focusing it; some apps ignore posted keys, so the step says to check
  the result. Menu shortcuts (`cmd+a`, `cmd+s`) posted in the background
  don't reach the menus (TextEdit ignored `cmd+a`): use a `focus` step and
  `focused: true` for them. Pointer steps after a `focus` step never move the real pointer:
  perch keeps open-computer-use's global pointer and foreground input off.
- **macOS, refused apps:** open-computer-use leaves password managers out of
  the window list.
- **Apps without accessibility** (old toolkits, Wine, games, canvases) show no
  tree; use `read_screenshot` and `[x, y]` clicks there.
- **Drags** on Linux take pixels of a whole-screen screenshot; on Windows and
  macOS, pixels of the window's screenshot, like clicks.
- **Linux without glibc** (Alpine and other musl systems): perch itself runs,
  but the computer-use-linux build it downloads does not. Point
  `COMPUTER_USE_LINUX_BIN` at a build for your system.
- **Windows, background input:** keys and typing are posted to the window as
  messages. Classic Win32 fields take them; some newer apps (Chromium,
  Electron, WinUI) ignore them, so the step says to check the result.
  `focused: true` after a `focus` step sends real keystrokes instead.
- **Windows, classic controls** come forward when UI Automation acts on them:
  in CI, a WinForms button and check box (click, `action`) and Notepad's text
  field (`set`) all brought their window to the front. The step then says
  "the app came to the front".
- **Windows, trees** show no disabled or checked state: the runtime doesn't
  report them.
- **Windows, refused apps:** open-computer-use won't touch terminals,
  PowerShell, password managers or Windows Security. Apps running as
  administrator can be read but not clicked or typed into unless perch runs as
  administrator too.
- **Windows, speed:** the runtime runs every operation in a new process, so a
  crashing capture can't take perch down. On GitHub's Windows runner, reads
  took 0.1 s and `act_window` calls 0.5–1.2 s.

## ⬆️ Upgrading from 1.x

perch 1.x ran through `npx` from the npm package `@redfoxxo/perch`, which gets
no new versions.

1. Install perch as [above](#-install).
2. In your client's config, change
   `"command": "npx", "args": ["-y", "@redfoxxo/perch@1"]` to
   `"command": "perch"` (opencode: `"command": ["perch"]`).
3. On GNOME, the setup command is now `perch setup-window-targeting`. The
   extension you installed with 1.x keeps working.
4. Tool names, arguments, answers and permission rules stay the same. Two
   behaviour changes: unknown argument names are refused instead of ignored,
   and calls run one at a time.

## 🛠️ Development

Building from source, running the tests and releasing are described in
[DEVELOPMENT.md](DEVELOPMENT.md).

## 📄 License

[MIT](LICENSE). computer-use-linux and open-computer-use are MIT-licensed
projects of their own authors; perch downloads them from their releases and
does not include them.
