# Developing perch

`CLAUDE.md` holds the architecture and the rules every change keeps. Read it
before changing behaviour.

## Commands

perch is a Rust crate (stable Rust, 1.89 or newer).

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test                # unit tests and the replay: no desktop, no network
cargo build --release     # target/release/perch
```

TLS and SHA-256 come from aws-lc-rs, which compiles C: a C compiler is needed. Static musl
builds need `musl-gcc` (`musl-tools`) with `CC_<target>=musl-gcc`; clang with the host's glibc
headers fails to link (`__isoc23_sscanf`).

Run them before every commit. CI (`.github/workflows/ci.yml`) runs the same on
every push to `main` and `stable` and on pull requests, with `cargo test` on
Linux, macOS and Windows.

To try a build, point your MCP client at `target/release/perch` instead of the
installed `perch`. Both use the same downloaded desktop program.

## Replay and golden files

`tests/golden/tools.json` is the released `tools/list`: names, descriptions,
schemas and annotations are a contract with clients' approval rules and with
every model prompt, so a change there is deliberate.

`tests/golden/transcripts.json` holds every tool call of
`tests/golden/scenarios.json`, as the TypeScript perch 1.1.0 answered it: the
answer, and the requests to the desktop program. `src/replay.rs` replays them
with a fake computer-use-linux (a scenario's `answers`, per tool) and a fake
open-computer-use (a scenario's `runtime`, over the records in
`notepad.json`); the fakes' rules are in that file. Pictures are compared as
their size and a digest of their pixels. A change that alters an answer edits
the step's recorded answer by hand, in the same commit.

## Windows desktop check

```sh
cargo build --release
node scripts/e2e-windows.mjs
```

Windows only, in a signed-in desktop session; needs Node.js, and nothing from
npm. It compiles a small WinForms test app with the C# compiler built into
Windows, drives it and Notepad (on a new file of its own) through the built
perch, prints every answer and its time, and exits 1 if a check fails. Its
first call downloads open-computer-use, as a user's does. It types into
Notepad and kills the Notepad process it started, so it refuses to start while
another Notepad window is open. CI runs it on `windows-latest`.

There is no Linux or macOS check of this kind: it would drive your real
windows, and macOS lets no CI runner grant the app its permissions. After a
change to `src/linux.rs` or `src/macos.rs`, try the five tools by hand on that
desktop.

## Moving to a new computer-use-linux or open-computer-use

Both versions and the SHA-256 of every downloaded file are in `src/fetch.rs`.

1. **computer-use-linux:** change `COMPUTER_USE_LINUX`, then the six
   checksums in `LINUX_ASSETS` from the release's `.sha256` files:

   ```sh
   v=0.7.72
   for f in computer-use-linux computer-use-linux-cosmic computer-use-linux-indicator; do
     for a in x86_64 aarch64; do
       curl -fsSL "https://github.com/agent-sh/computer-use-linux/releases/download/v$v/$f-$a-unknown-linux-gnu.sha256"
     done
   done
   ```

2. **open-computer-use:** change `OPEN_COMPUTER_USE` and
   `OPEN_COMPUTER_USE_PACKAGE` (the release's `.tgz` and the `sha256sum` of
   that file). Check that the package still has
   `package/dist/windows/{amd64,arm64}/open-computer-use.exe` and
   `package/dist/Open Computer Use.app/`, and that the app's tree lines and
   `get_window_state` answer keep the shapes `src/macos.rs` reads.
3. `cargo test`. `src/upstream.rs` names the fields perch reads from
   computer-use-linux; `src/windows.rs` the request and answer fields of
   open-computer-use's `op` command.
4. Try the five tools on a real desktop (Linux) and let CI run the Windows
   desktop check.
5. Update the versions in `README.md` (the "measured against" line and the
   download table) and the changelog.

The `upstream` workflow runs weekly and opens one issue, "Upstream: <program>
<version> is out", when a pinned desktop program has a newer release.

## Measuring tools/list

The tool list costs context on every request. Measure it after changing a
description or a schema:

```sh
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"size","version":"0"}}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' \
  | target/release/perch 2>/dev/null | tail -1 | jq -c '.result.tools' | wc -c
```

## Branches

| Branch | Purpose |
|---|---|
| `main` | Development. All work happens here. |
| `stable` | The default branch: the released state. Only the release workflow moves it. |

## Releasing

1. Bump `version` in `Cargo.toml` (the only place it lives: `perch --version`
   and `serverInfo.version` read it) and run `cargo build` so `Cargo.lock`
   follows. Turn `## Unreleased` in `CHANGELOG.md` into
   `## X.Y.Z — YYYY-MM-DD` (the workflow looks for `^## X.Y.Z — `).
2. Commit on `main`, tag `vX.Y.Z`, push both.
3. The `release` workflow checks that the tag matches `Cargo.toml` and the
   changelog, runs the CI checks on the tag, builds the five binaries and
   `perch.mcpb` (`mcpb/build.sh`), starts the bundle on Linux
   (`mcpb/smoke.sh`), publishes a GitHub Release with the files, `SHA256SUMS`
   and the changelog section (with a GitHub build attestation for each file:
   `gh attestation verify <file> --repo RedFoxxo/perch`), moves `stable` to
   the release, then publishes
   `server.json` to the MCP Registry with the new version, bundle URL and
   checksum.
4. `cargo publish` puts the crate `perch-mcp` on crates.io (needs the
   crates.io sign-in; not automated).
5. Glama: put the release commit (`git rev-parse 'vX.Y.Z^{commit}'`) in
   **Pinned commit SHA** on the Glama admin page, save, then build and release
   (see below).

`mcpb/manifest.json` is the bundle's manifest; the build adds the version and
the tool list. The bundle holds the Windows binary and both Linux builds (the
systems perch controls). On Linux it starts `/bin/sh server/launch.sh`, never
the binary directly (mcpb issue #294: files extracted without the execute
bit). `mcpb/smoke.sh <perch.mcpb>` unpacks it with every file 0600, starts it
through `launch.sh` and expects `tools/list` to equal
`tests/golden/tools.json`.

Asset names (`perch-linux-x64`, `perch-linux-arm64`, `perch-macos-x64`,
`perch-macos-arm64`, `perch-windows-x64.exe`, plus `perch.mcpb` and
`SHA256SUMS`) are a contract with `install.sh`, `install.ps1` and installers
built on them: never rename them. Linux builds are static (musl). The bundle holds the Windows and Linux
builds; macOS users install with `install.sh`.

Version and name places: `Cargo.toml` (version, crate `perch-mcp`), the
changelog heading and the tag. `server.json` and `mcpb/manifest.json` carry
`0.0.0` placeholders the workflow fills in; `MCP_PUBLISHER_VERSION` in
`release.yml` and the mcpb version in `mcpb/build.sh` are bumped by hand.

## Install scripts

`install.sh` (Linux, macOS) and `install.ps1` (Windows PowerShell 5.1+)
download a release file, check it against `SHA256SUMS`, install it, and run
`perch fetch` so the desktop program is there before the first tool call (a
failed fetch only prints a note: perch tries again on first use). Users run
them from `main`:

```sh
curl -fsSL https://raw.githubusercontent.com/RedFoxxo/perch/main/install.sh | sh
irm https://raw.githubusercontent.com/RedFoxxo/perch/main/install.ps1 | iex
```

Default folders: `~/.local/bin`, or `%LOCALAPPDATA%\Programs\perch` on
Windows. `PERCH_VERSION`, `PERCH_INSTALL_DIR` and `PERCH_NO_MODIFY_PATH` are a
contract with installers built on the scripts. CI runs both against the latest
release on Linux, macOS and Windows, twice each.

## Glama

Glama lists perch from `stable`. It does not build the repository's
`Dockerfile` (that one is for `docker build` users); its image comes from the
form at <https://glama.ai/mcp/servers/RedFoxxo/perch/admin/dockerfile>:

| Field | Value |
|---|---|
| Pinned commit SHA | `git rev-parse 'vX.Y.Z^{commit}'` |
| Placeholder parameters | `{}` |
| CMD arguments | `["mcp-proxy", "--", "perch"]` |

Build steps:

```json
[
  "apt-get update && apt-get install -y --no-install-recommends build-essential ca-certificates curl && rm -rf /var/lib/apt/lists/*",
  "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable --profile minimal",
  ". \"$HOME/.cargo/env\" && cargo build --release --locked",
  "install -m 0755 target/release/perch /usr/local/bin/perch"
]
```

Environment variables JSON schema:

```json
{
  "type": "object",
  "properties": {
    "PERCH_HOME": { "type": "string", "description": "Folder for the desktop program perch downloads (default ~/.local/share/perch, on Windows %LOCALAPPDATA%\\perch)" }
  }
}
```
