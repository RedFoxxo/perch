#!/bin/sh
# Starts perch from the bundle on Linux. The host runs this file with /bin/sh,
# which only needs to read it, because bundle files can be extracted without
# the execute bit. So this script restores it on the program it starts, then
# exec replaces it: nothing stays running next to perch.
dir=$(dirname "$0")
case $(uname -m) in
  aarch64 | arm64) bin=$dir/perch-linux-arm64 ;;
  *) bin=$dir/perch-linux-x64 ;;
esac
[ -x "$bin" ] || chmod u+x "$bin"
exec "$bin" "$@"
