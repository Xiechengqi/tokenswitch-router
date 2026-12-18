#!/usr/bin/env bash
# Exercise the uninstaller's discovery and removal inside a temporary tree.
# It never touches services, processes or the operator's real files.
set -euo pipefail
cd "$(dirname "$0")/../.."
source ./uninstall-client.sh
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT

BIN_DIR=$temp/usr/local/bin
SYSTEMD_DIR=$temp/etc/systemd/system
SYSTEMD_RUNTIME=$temp/no-systemd
SYSTEMD_LIB_DIRS=("$temp/lib/systemd/system")
INIT_DIR=$temp/etc/init.d
CONF_DIR=$temp/etc/conf.d
RUNLEVELS_DIR=$temp/etc/runlevels
RUN_DIR=$temp/run
PROC_DIR=$temp/proc
DATA_DIRS=("$temp/root/.tokenswitch-client" "$temp/var/lib/tokenswitch-client")
ALPINE_USER=tokenswitch-ci-absent-user
mkdir -p "$BIN_DIR" "$SYSTEMD_DIR/multi-user.target.wants" "${SYSTEMD_LIB_DIRS[0]}" "$INIT_DIR" \
  "$CONF_DIR" "$RUNLEVELS_DIR/default" "$RUN_DIR" "$PROC_DIR" "${DATA_DIRS[@]}" \
  "$temp/custom" "$temp/unrelated"

touch "$BIN_DIR/tokenswitch-client" "$BIN_DIR/tokenswitch-client.bak" "$BIN_DIR/.tokenswitch-client.new" \
  "$BIN_DIR/.tokenswitch-client.Ab12Cd" "$BIN_DIR/other-tool" \
  "$SYSTEMD_DIR/tokenswitch-client.service" "${SYSTEMD_LIB_DIRS[0]}/tokenswitch-client.service" \
  "$INIT_DIR/tokenswitch-client" "$CONF_DIR/tokenswitch-client" "$RUN_DIR/tokenswitch-client.pid" \
  "${DATA_DIRS[0]}/server.json" "${DATA_DIRS[1]}/.tokenswitch-client.lock" \
  "$temp/custom/server.json" "$temp/unrelated/notes.txt"
ln -s "$SYSTEMD_DIR/tokenswitch-client.service" "$SYSTEMD_DIR/multi-user.target.wants/tokenswitch-client.service"
ln -s "$INIT_DIR/tokenswitch-client" "$RUNLEVELS_DIR/default/tokenswitch-client"
mkdir "${DATA_DIRS[0]}/backups"

# A custom data dir with Client state is removed.
TOKENSWITCH_CLIENT_CONFIG_DIR=$temp/custom/
collect
[ "${#PIDS[@]}" -eq 0 ]
[ "${#BINARIES[@]}" -eq 4 ]
[ "${#SERVICE_FILES[@]}" -eq 6 ]
[ "${#DATA[@]}" -eq 3 ]
if nothing_installed; then exit 1; fi
remove_all >/dev/null
[ "${#FAILED[@]}" -eq 0 ]
for gone in "$BIN_DIR/tokenswitch-client" "$BIN_DIR/tokenswitch-client.bak" "$BIN_DIR/.tokenswitch-client.new" \
  "$BIN_DIR/.tokenswitch-client.Ab12Cd" "$SYSTEMD_DIR/tokenswitch-client.service" \
  "$SYSTEMD_DIR/multi-user.target.wants/tokenswitch-client.service" "$INIT_DIR/tokenswitch-client" \
  "$RUNLEVELS_DIR/default/tokenswitch-client" "$RUN_DIR/tokenswitch-client.pid" "${DATA_DIRS[@]}" "$temp/custom"; do
  if [ -e "$gone" ] || [ -L "$gone" ]; then echo "Uninstaller left $gone" >&2; exit 1; fi
done
[ -e "$BIN_DIR/other-tool" ]

# A second run finds nothing, and a directory without Client state is kept.
TOKENSWITCH_CLIENT_CONFIG_DIR=$temp/unrelated
collect
nothing_installed
[ "${SKIPPED_DIRS[*]}" = "$temp/unrelated" ]
[ -e "$temp/unrelated/notes.txt" ]

# Top-level and relative directories are never data directories.
if is_client_data_dir / || is_client_data_dir relative/dir; then exit 1; fi

# Unknown options are rejected; --yes skips the terminal prompt.
if (parse_uninstall_args --bogus) >/dev/null 2>&1; then exit 1; fi
parse_uninstall_args --yes
[ "$ASSUME_YES" -eq 1 ]
confirm
echo "client uninstaller ok"
