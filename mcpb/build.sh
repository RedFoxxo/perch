#!/bin/sh
# Builds perch.mcpb, the MCP Bundle Claude Desktop installs with one click and
# the MCP Registry lists, from a release's files.
#
#   mcpb/build.sh <version> <folder with the release files> <output .mcpb>
#
# One bundle serves Windows and Linux, the systems perch controls: the Windows
# binary and both Linux builds; launch.sh starts the right one on Linux.
set -eu

version=$1
assets=$2
out=$3
root=$(cd "$(dirname "$0")/.." && pwd)

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/server"
cp "$assets/perch-windows-x64.exe" "$stage/server/perch.exe"
cp "$assets/perch-linux-x64" "$assets/perch-linux-arm64" "$root/mcpb/launch.sh" "$stage/server/"
chmod 755 "$stage/server/perch-linux-x64" "$stage/server/perch-linux-arm64" "$stage/server/launch.sh"
cp "$root/LICENSE" "$stage/"

# The version, and the tools as the server lists them (tests/golden/ pins that list).
jq --arg v "$version" --slurpfile golden "$root/tests/golden/tools.json" \
  '.version = $v | .tools = [$golden[0][] | { name, description }]' \
  "$root/mcpb/manifest.json" > "$stage/manifest.json"

mcpb="npx -y @anthropic-ai/mcpb@2.1.2"
$mcpb validate "$stage/manifest.json"
$mcpb pack "$stage" "$out"
