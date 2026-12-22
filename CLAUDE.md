# CLAUDE.md

Guidance for working in this repository.

## What this is

**perch** is a small MCP server for desktop control. Goal: five compact tools
over a desktop program that does the real work, costing the agent's context as
little as possible. It drives the user's real desktop, so every step that
could show a window or reach another app is refused unless the agent asked for
it.

perch is generic: it must not mention or depend on any other plugin, tool or
company workflow.

Status: the Rust rewrite of the TypeScript 1.1.0 (2.0.0) with the same tools;
the version is in `Cargo.toml`. Answers started as the TypeScript build's and
have moved on since (see "Answers started as the TypeScript build's"). Released as one executable (GitHub Release binaries,
install scripts, Claude Desktop bundle, crates.io `perch-mcp`); clients run
`perch`. The desktop programs are not part of perch: it downloads one checked
version on first use.

## Rules every change keeps

- **Tool names, parameters and env vars are a contract** with clients'
  approval rules: never rename or remove one in a 2.x release. The name
  prefix is the approval contract (`read_` looks, `act_` changes);
  `tools::list` marks `read_` tools read-only unless they set `raises`.
- **Tokens matter.** Every byte of a tool description or schema is in every
  session. Say a thing once, in the tool description, not per field. A test
  in `src/tools/mod.rs` caps the tool list at 5,000 characters, and
  `tests/golden/tools.json` pins it.
- **Answers are short text:** one line per window, element or step; failures
  carry the desktop program's whole reason. Typed text is never echoed.
- **Refusals happen before anything is sent,** and say how to recover. A step
  that failed midway reports what already ran.
- **Downloads are pinned and checked.** `src/fetch.rs` names one version of
  each desktop program and the SHA-256 of every file; nothing is run that
  does not match (open-computer-use's package is checked when it is
  downloaded, computer-use-linux's files also before they first run).

## Stack

Rust (edition 2024, stable, 1.89 or newer): `tokio` (current-thread runtime),
`mcp-den` (the MCP stdio layer shared with the other servers), `serde`/`serde_json`, `reqwest` with rustls and aws-lc-rs (the first-use download),
`aws-lc-rs` (SHA-256), `flate2` (PNG data, the gzip of open-computer-use's
package), `tar`, `base64`. No MCP SDK: `mcp-den` serves the protocol and `src/client.rs` is a minimal client for the desktop programs that are MCP
servers (computer-use-linux, open-computer-use's macOS app). Add a
crate only for a concrete need these cannot meet.

The version lives only in `Cargo.toml`. Commands, the Windows desktop check,
moving to a new desktop program and releasing: `DEVELOPMENT.md`.

## Architecture

```
src/
  main.rs       `perch` (stdio server; picks the backend by system), `perch fetch`, `perch setup-window-targeting`,
                `perch doctor`, `perch fix`, --version, --help
  doctor.rs     `perch doctor` and `perch fix` (Linux; on macOS the app's two permissions): the probe, the list of needs, how each fix gets root
                (sudo, pkexec, or the host's dialog through Hyprland), and the JSON installers read. With
                nothing missing it asks the desktop program what `read_status` asks (`tools::read::doctor`)
  mcp.rs        the wiring of the shared `mcp-den` crate (`den`), which does the protocol: both eras, discover, cancellation, panic
                safety, client name. Here: the tool list, `OnClose::Stop` (calls running at stdin close are dropped), and a
                lock so one tool call runs at a time (they share a desktop and a session)
  backend.rs    the Backend trait: tools call it with computer-use-linux's tool names and argument shapes.
                parse_result turns an MCP answer into ok/data/message/images; Unsupported for other systems
  client.rs     a minimal MCP client over stdio: starts a desktop program's server, matches answers by id
  linux.rs      the Linux backend: starts computer-use-linux as an MCP server on the first call (program()
                builds the command and its environment), starts it again after it exits
  macos.rs      the macOS backend: open-computer-use's macOS app as an MCP server (run as the app, so macOS
                grants the app its permissions), answered in computer-use-linux's shapes. Its tree comes as
                text lines, kept as element lines, shortened; an e-ref follows its element through the app's
                renumbering.
                Compiled and tested everywhere
  windows.rs    the Windows backend: answers the same tool names in computer-use-linux's shapes over
                open-computer-use's `op` command, one process per operation. Every request sets every gate
                itself (`request()`), so the user's environment can't widen one. Compiled and tested everywhere
  fetch.rs      the pinned versions and SHA-256 of both desktop programs; downloads into PERCH_HOME
                (data folder) on first use, written next to the target and renamed over it. The data folder
                must be the user's own; computer-use-linux's files are re-hashed once per process before
                they run; old version folders are removed after a download
  upstream.rs   serde shapes of computer-use-linux's answers, only the fields perch reads
  tree.rs       a tree as indented lines `[e34 button "Save"]`; off-screen elements and unnamed containers left out
  png.rs        decodes and shrinks the PNGs open-computer-use returns, so Windows screenshots fit `max_edge`
  js.rs         JavaScript's number text, Math.round, UTF-16 lengths and JSON.stringify, where Rust differs
  tools/
    mod.rs      Ctx, Session (the last tree snapshot, screenshot sizes and scales, known windows), the five
                tools with their schemas, tools/list, call
    args.rs     reads arguments as the schemas describe them; first problem with its path; unknown names refused
    read.rs     read_windows, read_window, read_screenshot, read_status
    act.rs      act_window: step parsing, the refusals, one line per step, what comes back after; wait_for/expect
                (`Condition`) read the tree through read::window and put the agent's last tree back as the baseline;
                an e-ref is sent only while it means what it did in the last tree shown (`Session::seen`)
  replay.rs     (test) replays tests/golden/transcripts.json against the tools, with both backends faked
tests/golden/   tools.json (the released tools/list), scenarios.json and transcripts.json (recorded calls with
                their answers), the fixture files
scripts/e2e-windows.mjs   drives a test app and Notepad through the built perch on a real Windows desktop (CI)
```

## Answers started as the TypeScript build's

Answers are text the model reads, and the port kept them; later releases changed
some on purpose: failures are worded by `perch_terms` (2.2.1), `act_window`'s tree
after an action is only the lines that changed (`read::changes`, `window_after`;
2.3.0), a step's line says when the window came to the front, and `read_screenshot`
repeats computer-use-linux's warnings. `DEVIATIONS` in `src/replay.rs` and the
hand-edited recorded answers hold the difference. `src/js.rs` does
what JavaScript did where Rust differs: number to text (`236`, not `236.0`),
`Math.round` for screenshot points, lengths and cuts in UTF-16 units,
`JSON.stringify` for quoted names. Use it for every number or cut that reaches
an answer or a request. Window ids are numbers (compositor addresses up to
2^53): `tools::key` makes the map key, `js::number` the JSON.

## Backend rules

- A `Backend::call` that returns `Err` means the desktop program could not be
  reached or answered nonsense: the step may or may not have run, and
  `act_window` says so ("unknown"). A refusal or failure the program reported
  is `Ok` with `ok: false`.
- Linux: `COMPUTER_USE_LINUX_HYPRLAND_BACKGROUND=1` and the client's name as
  `COMPUTER_USE_LINUX_AGENT_NAME` are set unless the user set them.
  `COMPUTER_USE_LINUX_BIN` replaces perch's download.
- Windows: background requests keep the runtime's own refusals (no real
  pointer, no focus, no UI Automation text fallback); only steps after a
  `focus` step open the foreground gate. Pointer steps re-read the window's
  bounds and refuse when it changed size since its screenshot.
- macOS: every request runs with the global pointer and foreground input gates off
  (`gated()`); a plain element click is the `AXPress` action. The app numbers elements anew
  whenever it looks at a window, and it looks after every action and screenshot: an e-ref is
  sent as the index its element has in the app's last look, found by its line up to its value
  and its parents' (`look()`), and refused when it is gone or no longer the only one like it.
  Lines lose what the agent needs not (`compact()`): identifiers of named elements, links'
  query strings, unnamed icons and groups. Pointer steps take
  pixels of the app's own capture; the app drops it after each step, so perch looks again and
  refuses when the window changed size.
- Window ids come back for new windows once a window closes: `act_window`
  lists windows first and refuses an id whose app or process changed.

## Tests

`cargo test` runs everything without a desktop or network. `src/replay.rs`
replays `tests/golden/transcripts.json`: 234 tool calls the TypeScript perch
answered, recorded through a real MCP client with a fake computer-use-linux
(answers per tool) and a fake open-computer-use (`op` over Notepad's records
in `notepad.json`). Each answer and each request to the desktop program must
match. `DEVIATIONS` there lists the wording that changed on purpose, and
refused arguments are compared by their start only: perch words those itself.
A change that alters an answer edits the step's recorded answer by hand, in
the same commit (the TypeScript recorder is gone).

Unit tests sit next to the code and use no real desktop. Bug fixes start with
a failing test. Tests check what a user or the agent would notice: what an
answer contains, what is refused, what is sent.

The real desktop is covered by `scripts/e2e-windows.mjs` on CI's Windows
runner. There is no Linux end-to-end check: it would drive your real windows.
