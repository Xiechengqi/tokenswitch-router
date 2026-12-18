#!/usr/bin/env bash
#
# Uninstall tokenswitch-client from this host: stop and remove its service,
# remove its binaries, and delete its local data (providers, credentials,
# settings, usage and backups). This cannot be undone.
#
#   curl -fsSL https://ROUTER/uninstall-client.sh | bash
#   curl -fsSL https://ROUTER/uninstall-client.sh | bash -s -- --yes
#
# The Router keeps this Client's registration and reserved subdomain. Remove
# it under Client -> Mine on the Router to release the address.
#
set -uo pipefail
umask 077
UNINSTALLER_SOURCE=${BASH_SOURCE[0]:-}

SERVICE=tokenswitch-client
BIN_DIR=/usr/local/bin
SYSTEMD_DIR=/etc/systemd/system
SYSTEMD_RUNTIME=/run/systemd/system
# The shipped unit (deploy/tokenswitch-client.service) may have been copied here.
SYSTEMD_LIB_DIRS=(/lib/systemd/system /usr/lib/systemd/system)
INIT_DIR=/etc/init.d
CONF_DIR=/etc/conf.d
RUNLEVELS_DIR=/etc/runlevels
RUN_DIR=/run
PROC_DIR=/proc
# Config dirs used by install-client.sh, the shipped systemd unit and the
# Alpine installer. A custom TOKENSWITCH_CLIENT_CONFIG_DIR is added at runtime.
DATA_DIRS=(/root/.tokenswitch-client /var/lib/tokenswitch-client)
ALPINE_USER=tokenswitch
STOP_TIMEOUT=20

INFO() { printf '\033[44;37m[%s]\033[0m %s\n' "$(date '+%Y-%m-%d %H:%M:%S')" "$1"; }
YELLOW() { printf '\033[44;37m[%s]\033[0m \033[33m%s\033[0m\n' "$(date '+%Y-%m-%d %H:%M:%S')" "$1"; }
ERROR() { printf '\033[41;37m[%s]\033[0m %s\n' "$(date '+%Y-%m-%d %H:%M:%S')" "$1" >&2; exit 1; }

USAGE() {
  printf 'Usage: bash uninstall-client.sh [--yes]\n'
  printf '  --yes   Skip the confirmation prompt (needed without a terminal).\n'
}

parse_uninstall_args() {
  ASSUME_YES=0
  while [ "$#" -gt 0 ]; do
    case "$1" in
      -y|--yes) ASSUME_YES=1 ;;
      -h|--help) USAGE; exit 0 ;;
      *) USAGE; ERROR "Unknown option: $1" ;;
    esac
    shift
  done
}

# Binaries the installer, self-update and its rollback leave behind,
# including interrupted staging files.
client_binaries() {
  local path
  for path in "$BIN_DIR/$SERVICE" "$BIN_DIR/$SERVICE.bak" "$BIN_DIR/.$SERVICE.new" \
    "$BIN_DIR"/.$SERVICE.?????? "$BIN_DIR"/.ts-install.??????; do
    [ -e "$path" ] || [ -L "$path" ] || continue
    printf '%s\n' "$path"
  done
}

client_service_files() {
  local path
  for path in "$SYSTEMD_DIR/$SERVICE.service" "$SYSTEMD_DIR/$SERVICE.service.d" \
    "$SYSTEMD_DIR"/*.wants/"$SERVICE.service" "${SYSTEMD_LIB_DIRS[@]/%//$SERVICE.service}" \
    "$INIT_DIR/$SERVICE" "$CONF_DIR/$SERVICE" "$INIT_DIR"/.ts-install.??????; do
    [ -e "$path" ] || [ -L "$path" ] || continue
    printf '%s\n' "$path"
  done
  [ -d "$RUNLEVELS_DIR" ] && find "$RUNLEVELS_DIR" -mindepth 2 -maxdepth 2 -name "$SERVICE" 2>/dev/null
  return 0
}

# A directory is deleted only when it is a real, non-root directory that holds
# Client state. This keeps a mistyped TOKENSWITCH_CLIENT_CONFIG_DIR from
# erasing unrelated files.
is_client_data_dir() {
  local dir=$1 real
  case "$dir" in /*) ;; *) return 1 ;; esac
  [ -d "$dir" ] && [ ! -L "$dir" ] || return 1
  real=$(cd "$dir" 2>/dev/null && pwd -P) || return 1
  # Never a top-level directory such as /root or /data, nor a home directory.
  [[ "$real" == /*/* ]] || return 1
  [ "$real" != "${HOME:-/root}" ] || return 1
  [ -e "$dir/server.json" ] || [ -e "$dir/.tokenswitch-client.lock" ] \
    || [ -e "$dir/.tokenswitch-uninstalled" ] || [ -z "$(ls -A "$dir" 2>/dev/null)" ]
}

client_data_dirs() {
  local dir seen=" "
  for dir in "${TOKENSWITCH_CLIENT_CONFIG_DIR:-}" "${DATA_DIRS[@]}"; do
    [ -n "$dir" ] || continue
    dir=${dir%/}
    case "$seen" in *" $dir "*) continue ;; esac
    seen="$seen$dir "
    is_client_data_dir "$dir" && printf '%s\n' "$dir"
  done
  return 0
}

# Client processes, matched by the executable path so a self-update helper or
# a copy started by hand is also found. The kernel appends " (deleted)" once
# the file was replaced or removed.
client_pids() {
  local proc exe pid
  for proc in "$PROC_DIR"/[0-9]*; do
    pid=${proc##*/}
    [ "$pid" = "$$" ] && continue
    exe=$(readlink "$proc/exe" 2>/dev/null) || continue
    exe=${exe% (deleted)}
    case "$exe" in
      "$BIN_DIR/$SERVICE"|"$BIN_DIR/$SERVICE.bak"|"$BIN_DIR/.$SERVICE".*|"$BIN_DIR"/.ts-install.*)
        printf '%s\n' "$pid" ;;
    esac
  done
  return 0
}

alpine_user_present() {
  command -v getent >/dev/null 2>&1 || return 1
  local home
  home=$(getent passwd "$ALPINE_USER" 2>/dev/null | cut -d: -f6) || return 1
  [ "$home" = /var/lib/tokenswitch-client ]
}

collect() {
  mapfile -t BINARIES < <(client_binaries)
  mapfile -t SERVICE_FILES < <(client_service_files)
  mapfile -t DATA < <(client_data_dirs)
  mapfile -t PIDS < <(client_pids)
  REMOVE_USER=0
  alpine_user_present && REMOVE_USER=1
  SKIPPED_DIRS=()
  local dir
  for dir in "${TOKENSWITCH_CLIENT_CONFIG_DIR:-}"; do
    [ -n "$dir" ] && [ -e "$dir" ] && ! is_client_data_dir "${dir%/}" && SKIPPED_DIRS+=("$dir")
  done
  return 0
}

nothing_installed() {
  [ "${#BINARIES[@]}" -eq 0 ] && [ "${#SERVICE_FILES[@]}" -eq 0 ] && [ "${#DATA[@]}" -eq 0 ] \
    && [ "${#PIDS[@]}" -eq 0 ] && [ "$REMOVE_USER" -eq 0 ]
}

print_plan() {
  local item
  printf '\nThe following will be removed from this host:\n'
  [ "${#PIDS[@]}" -eq 0 ] || printf '  process      %s\n' "${PIDS[*]}"
  for item in "${SERVICE_FILES[@]}"; do printf '  service      %s\n' "$item"; done
  for item in "${BINARIES[@]}"; do printf '  binary       %s\n' "$item"; done
  for item in "${DATA[@]}"; do printf '  data         %s\n' "$item"; done
  [ "$REMOVE_USER" -eq 0 ] || printf '  user/group   %s\n' "$ALPINE_USER"
  for item in "${DATA[@]}"; do
    if [ -e "$item/market-lease.json" ]; then
      YELLOW "This Client has rental state ($item/market-lease.json). Removing it ends service for any current tenant."
      break
    fi
  done
  printf '\nProviders, credentials, settings, usage and backups in the data directories are deleted permanently.\n\n'
}

confirm() {
  [ "$ASSUME_YES" -eq 1 ] && return 0
  local answer=""
  ( : </dev/tty ) 2>/dev/null || ERROR "No terminal to confirm. Re-run with --yes to uninstall."
  printf 'Type "uninstall" to continue: '
  read -r answer </dev/tty || answer=""
  [ "$answer" = uninstall ] || ERROR "Cancelled. Nothing was removed."
}

stop_services() {
  if command -v systemctl >/dev/null 2>&1 && [ -d "$SYSTEMD_RUNTIME" ]; then
    if systemctl cat "$SERVICE.service" >/dev/null 2>&1; then
      INFO "Stopping systemd service $SERVICE"
      systemctl stop "$SERVICE.service" >/dev/null 2>&1 || YELLOW "systemctl stop $SERVICE failed; stopping the process directly"
      systemctl disable "$SERVICE.service" >/dev/null 2>&1 || true
    fi
  fi
  if command -v rc-service >/dev/null 2>&1 && [ -e "$INIT_DIR/$SERVICE" ]; then
    INFO "Stopping OpenRC service $SERVICE"
    rc-service "$SERVICE" stop >/dev/null 2>&1 || YELLOW "rc-service $SERVICE stop failed; stopping the process directly"
    command -v rc-update >/dev/null 2>&1 && rc-update del "$SERVICE" >/dev/null 2>&1
  fi
  return 0
}

stop_processes() {
  local pids waited=0
  mapfile -t pids < <(client_pids)
  [ "${#pids[@]}" -eq 0 ] && return 0
  INFO "Stopping $SERVICE processes: ${pids[*]}"
  kill -TERM "${pids[@]}" 2>/dev/null
  while [ "$waited" -lt "$STOP_TIMEOUT" ]; do
    mapfile -t pids < <(client_pids)
    [ "${#pids[@]}" -eq 0 ] && return 0
    sleep 1
    waited=$((waited + 1))
  done
  YELLOW "Processes still running after ${STOP_TIMEOUT}s; killing ${pids[*]}"
  kill -KILL "${pids[@]}" 2>/dev/null
  sleep 1
  mapfile -t pids < <(client_pids)
  [ "${#pids[@]}" -eq 0 ] || ERROR "Cannot stop $SERVICE (pids ${pids[*]}). Service files, binaries and data were kept."
}

remove_paths() {
  local label=$1 path
  shift
  for path in "$@"; do
    # /lib may be a link to /usr/lib, so the same file can be listed twice.
    [ -e "$path" ] || [ -L "$path" ] || continue
    rm -rf -- "$path" || { FAILED+=("$path"); continue; }
    INFO "Removed $label $path"
  done
}

remove_all() {
  FAILED=()
  # Re-read after stopping: services and self-update may have moved files.
  mapfile -t SERVICE_FILES < <(client_service_files)
  mapfile -t BINARIES < <(client_binaries)
  remove_paths service "${SERVICE_FILES[@]}"
  if command -v systemctl >/dev/null 2>&1 && [ -d "$SYSTEMD_RUNTIME" ]; then
    systemctl daemon-reload >/dev/null 2>&1 || true
    systemctl reset-failed "$SERVICE.service" >/dev/null 2>&1 || true
  fi
  remove_paths binary "${BINARIES[@]}"
  rm -f -- "$RUN_DIR/$SERVICE.pid" "$RUN_DIR/$SERVICE-install.lock"
  remove_paths data "${DATA[@]}"
  if [ "$REMOVE_USER" -eq 1 ]; then
    if command -v deluser >/dev/null 2>&1; then
      deluser "$ALPINE_USER" >/dev/null 2>&1 || true
      command -v delgroup >/dev/null 2>&1 && delgroup "$ALPINE_USER" >/dev/null 2>&1
    elif command -v userdel >/dev/null 2>&1; then
      userdel "$ALPINE_USER" >/dev/null 2>&1 || true
      command -v groupdel >/dev/null 2>&1 && groupdel "$ALPINE_USER" >/dev/null 2>&1
    fi
    if alpine_user_present; then FAILED+=("user $ALPINE_USER"); else INFO "Removed user $ALPINE_USER"; fi
  fi
  return 0
}

print_skipped() {
  local item
  for item in "${SKIPPED_DIRS[@]}"; do
    YELLOW "Kept $item: it does not look like a Client data directory."
  done
  return 0
}

print_summary() {
  local item
  printf '\n'
  if [ "${#FAILED[@]}" -gt 0 ]; then
    for item in "${FAILED[@]}"; do YELLOW "Could not remove $item"; done
    ERROR "TokenSwitch Client was only partly removed. Remove the items above by hand."
  fi
  print_skipped
  printf 'TokenSwitch Client 已卸载，本机服务、程序和数据均已删除。\n'
  printf 'Router 仍保留此 Client 的注册和子域名。请在 Router「Client → 我的」中卸载它，并勾选释放子域名。\n'
}

main() {
  parse_uninstall_args "$@"
  [ "$(id -u)" = 0 ] || ERROR "Run the uninstaller as root"
  collect
  if nothing_installed; then
    INFO "No TokenSwitch Client was found on this host."
    print_skipped
    exit 0
  fi
  print_plan
  confirm
  stop_services
  stop_processes
  remove_all
  print_summary
}

if [[ -z "$UNINSTALLER_SOURCE" || "$UNINSTALLER_SOURCE" = "$0" ]]; then
  main "$@"
fi
