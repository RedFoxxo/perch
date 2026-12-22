# Changelog

Versions follow [Semantic Versioning](https://semver.org/). The version lives in
`Cargo.toml` and is reported by `perch --version` and to MCP clients in the
server handshake.

## 2.4.1 — 2026-12-22

- After a `wait_for` or `expect` step, an e-ref could act on another element:
  the wait's read renumbered the tree without showing it. Such a ref is now
  refused before anything is sent, unless it is still the element in the tree
  you saw.

## 2.4.0 — 2026-12-18

- TLS prefers post-quantum key exchange (X25519MLKEM768) with aws-lc-rs instead
  of ring. Linux release binary: 3.88 MB before, 6.03 MB after. Building from source needs a C
  compiler (static musl builds: musl-gcc).
- MCP layer moved to the shared `mcp-den` crate; no change for clients.
- **`wait_for` and `expect` steps in `act_window`.** `wait_for` reads the
  window's tree inside perch until an element (`button "Save"`, or
  `gone: button "Save"`) shows or goes, up to `timeout` ms (default 3000), and
  then continues with the next step; `expect` checks once. A miss stops the
  call and says what the window shows instead. Timeouts count toward the 30 s
  of waits per call. To stay inside the tool list's 5,000 characters, the
  steps' schema no longer repeats `additionalProperties: false` (unknown names
  are still refused) and the window parameter lost its description.

- **MCP 2026-07-28.** Clients of the new stateless revision work: they skip
  the handshake, name their version in each request's `_meta`, and can ask
  `server/discover` what the server supports. Clients of 2025-11-25 and
  earlier keep the `initialize` handshake as before. The server no longer
  claims `tools.listChanged`, which it never sent.
- **computer-use-linux 0.7.72** (was 0.7.68): COSMIC key chords, windows
  matched by reverse-DNS app ids, and repeated pointer moves through uinput
  work as expected. On GNOME, the window-targeting Shell extension now answers
  only computer-use-linux's own programs: run `perch setup-window-targeting`
  again and log out and in to install it.

- **Cancelling a call works.** `notifications/cancelled` stops a running tool
  call at its next step and sends no answer, as the protocol says; before, a
  cancelled `act_window` kept driving the desktop. The `wait` steps of one
  call may add up to 30 s at most.
- **The agent hears upstream's warnings.** `read_window` says when
  computer-use-linux could only give the first part of a tree and had no file
  to hold the rest; `read_screenshot` repeats its notes about an off-screen
  window and a replaced clipboard; an unfocused `type` or `key` step on
  Linux outside Hyprland says "(the window came to the front)".
- **The off-screen note counts every element** under a hidden one, not only
  its root.
- **The data folder is checked.** perch refuses a `PERCH_HOME` that belongs
  to another user (and removes group and world write access from yours),
  hashes computer-use-linux's files once before it first runs them (a changed
  file is downloaded again), stops a download at 64 MB, and removes the
  folders of older versions after a download.
- `install.sh` runs `perch fetch` on macOS too and no longer says the platform
  has no desktop program. A PNG header that asks for gigabytes is refused
  before anything is allocated. Release files carry GitHub build attestations
  (`gh attestation verify <file> --repo RedFoxxo/perch`), and a weekly job
  opens an issue when a pinned desktop program has a newer release.

## 2.3.0 — 2026-12-11

- **After an action, only what changed.** `act_window`'s tree (the default
  after `read_window`) is now just the lines that changed since the last read,
  each after the line it follows, when every other line kept its e-ref and the
  change is shorter than the tree; "The tree did not change." when nothing
  did. Otherwise the whole tree comes back as before. A key press in GNOME
  Files answered 180 characters instead of its 1,511-character tree.
- Dependencies updated (`serde` 1.0.229, since yanked from crates.io, to 1.0.230).

## 2.2.1 — 2026-12-11

- **Linux: computer-use-linux 0.7.68** (was 0.7.53), downloaded and checked
  on first use as before.
- **Failures in perch's words.** When the desktop program refuses or fails a
  step, the reason names e-refs, windows and `read_window` instead of its own
  `element_index`, `window_id` and `get_app_state`, so the agent knows how to
  recover. The reason is otherwise kept whole.
- **Flatpak apps: how to act instead.** Their elements belong to another
  process (the sandbox's accessibility proxy), so the desktop program refuses
  every element step even right after a read. The refusal now says so and to
  use keys and typing, or a focus step and clicks at screenshot points, instead
  of reading the window again.

## 2.2.0 — 2026-12-11

- **macOS.** perch drives open-computer-use's macOS app (1.3.0, the version
  and package it already uses on Windows), downloaded on first use, checked,
  and kept whole as the signed app macOS grants its permissions to. The five
  tools work as on the other systems; element clicks, keys and typing go to
  the window's app in the background.
- **macOS trees are about half as long:** developer identifiers of named
  elements, help repeating a title, unnamed icons and groups, and links'
  query strings are left out, and a level is indented by one space (Safari's
  start page: 5,831 → 2,754 characters; a Google results page: 19,118 →
  10,232).
- **macOS e-refs follow their element** when the app renumbers a window
  after a step (a suggestion list opening, a row added): the step goes on,
  where it was refused before. It is still refused when the element is gone
  or another like it came or went.
- The tool descriptions name macOS where keys, typing and window
  screenshots stay in the background.
- **`perch doctor` and `perch fix` on macOS** report the app's Accessibility
  and Screen Recording permissions (`macos-accessibility`,
  `macos-screen-recording`) and the app itself (`macos-app`); `perch fix`
  opens each list in System Settings, shows the app in Finder to drag in, and
  waits until it is on.

## 2.1.1 — 2026-12-04

The first release with `doctor` and `fix`: 2.1.0 was tagged but never published,
because two of its own tests failed on other systems. The program is the same.

- **`perch doctor` and `perch fix`** check and repair a Linux desktop's setup:
  accessibility, the programs an input backend needs, `/dev/uinput` access,
  GNOME's window extension and optional OCR. `perch doctor --json` gives
  installers the same list; `perch fix <id>` repairs one item, `--all` every
  one perch can, `--undo` takes the setup back. Administrator rights come from
  sudo or the system's password dialog; perch never reads a password.

## 2.0.1 — 2026-12-04

- `read_windows` says in its description that it comes first and what the
  other tools take from it. The tool list grows by about 120 characters.

## 2.0.0 — 2026-12-04

perch 2.0 is one small program written in Rust, with the same five tools and
the same answers: the 234 tool calls recorded from 1.1.0 replay with the same
answer and the same requests to the desktop program.

- **No Node.js any more.** Install perch with the install script, the Claude
  Desktop bundle, a release file or `cargo install perch-mcp`; your client
  runs `perch` instead of `npx -y @redfoxxo/perch@1`. `@redfoxxo/perch` on npm
  stays at 1.x.
- **Much less memory.** perch takes about 4 MB instead of about 140 MB for two
  Node.js processes (plus `npm exec`). On Linux it starts computer-use-linux
  directly, without that program's Node.js wrapper.
- **perch downloads the desktop program itself**, the first time a tool needs
  it or when you run `perch fetch` (the install scripts do): computer-use-linux
  0.7.53 on Linux, open-computer-use 1.3.0 on Windows, the versions 1.1.0
  used. Each file is checked against a SHA-256 written in perch. They are kept
  in `~/.local/share/perch` (Windows: `%LOCALAPPDATA%\perch`), or in
  `PERCH_HOME`. On Linux, `COMPUTER_USE_LINUX_BIN` runs your own copy instead.
- **GNOME setup is `perch setup-window-targeting`** instead of
  `npx -y @redfoxxo/perch@1 setup-window-targeting`; `read_status` says so.
- **Unknown argument names are refused** instead of ignored, so a misspelled
  one is reported instead of silently dropped. Arguments that do not fit are
  reported in perch's own words, with the argument's path
  (`steps.0.count: must be at most 3`).
- **Tool calls run one at a time**, in the order they arrive: they share one
  desktop and one pointer.
- Windows: a screenshot that cannot be saved because the file exists says
  "the file already exists" instead of Node's `EEXIST` text.
- macOS builds are released too, so one setup can install perch on every
  system; there its tools answer that desktop control is not available yet,
  as before.

## 1.1.0 — 2026-11-19

- Windows: the same five tools over open-computer-use 1.3.0's Windows runtime
  (UI Automation, window messages, WGC/PrintWindow capture), started per
  operation with every input gate set by perch: element clicks, `set` and
  `action` through UI Automation, background keys and typing as window
  messages (marked "check the result"), real input only after a `focus`
  step. Window screenshots are shrunk to `max_edge` by perch; drags take
  window screenshot pixels.
- `read_status` shows a backend's own notes and setup advice.
- CI on Linux and Windows; on Windows it drives Notepad through perch
  (`scripts/e2e-windows.mjs`).
- `act_window` refuses `[x, y]` points (clicks, scrolls, drags) outside the
  screenshot they come from, which would land outside the window.
- Windows: `read_screenshot` with `file` saves only to a new absolute `.png`
  path, as on Linux, instead of replacing any file. A runtime that exits
  before reading its request is reported instead of crashing perch.
- An element whose primary action is named `constructor` (or another object
  key) is no longer taken for a click action.
- Trees cut text and field values at 1,000 characters, saying how many were
  left out.
- The tool list is 24% smaller (6.4 KB to 4.8 KB): no `$schema` lines or
  `execution` fields, element ref and point descriptions said once in
  `act_window`'s description, `[x, y]` as an array of two numbers.
- MCP SDK 1.32.2 and zod 4.6.7, which fix published advisories.
- The README covers requirements, setup for Claude Code, opencode and other
  clients, and limitations; maintainer notes moved to `DEVELOPMENT.md`.

## 1.0.0 — 2026-11-13

- First version: five tools (`read_windows`, `read_window`, `read_screenshot`,
  `read_status`, `act_window`) over computer-use-linux 0.7.53 on Linux.
- Compact trees with e-refs, screenshot pixels converted for clicks, element
  clicks without focusing the window (only for click, press and toggle
  actions), mouse steps only after an explicit `focus` step, refusal when a
  window id was reused by another app, and the server's whole failure
  reason (`message`, or `error` and its hint) with its recovery advice.
- Drags take pixels of a whole-screen screenshot, the capture pixels
  computer-use-linux's `drag` expects, instead of adding window pixels to
  logical window positions. A failing window list, an unreadable window
  and a cut-short tree are reported instead of looking empty. Steps already
  sent are reported when the desktop server fails midway.
- `perch setup-window-targeting` installs GNOME's Shell extension with the
  computer-use-linux perch runs, so setup tools need no second pin.
