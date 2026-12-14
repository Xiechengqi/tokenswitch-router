#!/usr/bin/env bash

#
# 2026/07/13
# install tokenswitch-client
#
set +x

umask 077
INSTALLER_SOURCE=${BASH_SOURCE[0]:-}

# println information
INFO() {
printf -- "\033[44;37m%s\033[0m " "[$(TZ=UTC-8 date "+%Y-%m-%d %H:%M:%S")]"
printf -- "%s" "$1"
printf "\n"
}

# println yellow color information
YELLOW() {
printf -- "\033[44;37m%s\033[0m " "[$(TZ=UTC-8 date "+%Y-%m-%d %H:%M:%S")]"
printf -- "\033[33m%s\033[0m" "$1"
printf "\n"
}

# println error information
ERROR() {
printf -- "\033[41;37m%s\033[0m " "[$(TZ=UTC-8 date "+%Y-%m-%d %H:%M:%S")]"
printf -- "%s" "$1"
printf "\n"
exit 1
}

check_if_in_china() {

if ! hash ping || ! hash curl
then
echo "Install ping and curl first please" && exit 1
fi
! ping -c 3 -W 3 1.1.1.1 &> /dev/null && ! ping -c 3 -W 3 baidu.com &> /dev/null && echo "Network exception, unable to connect to Ethernet !!!" && exit 1
check_location_api_arr=("3.0.3.0" "3.0.2.1" "3.0.2.9")
for check_location_api in ${check_location_api_arr[*]}
do
location=$(timeout 3 curl -SsL ${check_location_api} | grep location)
[ ".${location}" = "." ] && continue
echo "${location}" | grep -E -v '香港|澳门|台湾' | grep '中国' &> /dev/null && echo "China" || echo "Other"
break
done

}

USAGE() {
  YELLOW "Usage: bash install-client.sh ROUTER_URL OWNER_EMAIL [--client-subdomain NAME] [--disable-web-terminal]"
  YELLOW "Optional: download the script first, then use --password-stdin with a separate input stream."
}

parse_install_args() {
  [ "$#" -ge 2 ] || { USAGE; exit 1; }
  ROUTER=${1%/}
  OWNER=$2
  shift 2
  [[ "$ROUTER" =~ ^https?://[^[:space:]]+$ ]] || ERROR "Invalid Router URL"
  [[ "$OWNER" =~ ^[^@[:space:]]+@[^@[:space:]]+$ ]] || ERROR "Enter the email of the Router account that should own this Client"
  CLIENT_SUBDOMAIN=""
  DISABLE_WEB_TERMINAL=0
  PASSWORD_MODE=off
  unset INSTALL_PASSWORD
  # Old scripts placed a password in the third position. Never forward it
  # through argv, and never interpret an unknown option as a credential.
  if [ "$#" -gt 0 ] && [[ $1 != -* && $1 != disableWebTerminal ]]; then
    INSTALL_PASSWORD=$1
    PASSWORD_MODE=explicit
    shift
    YELLOW "Legacy password argument detected. Use --password-stdin to avoid shell history and process arguments."
  fi
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --password-stdin)
        [ "$PASSWORD_MODE" = off ] || ERROR "Specify the password once"
        [ -n "$INSTALLER_SOURCE" ] || ERROR "Download the script before using --password-stdin"
        IFS= read -rs INSTALL_PASSWORD || [ -n "$INSTALL_PASSWORD" ] || ERROR "Unable to read password"
        PASSWORD_MODE=explicit
        ;;
      --client-subdomain)
        [ "$#" -ge 2 ] && [ -n "$2" ] && [ -z "$CLIENT_SUBDOMAIN" ] || ERROR "Specify one Client subdomain"
        CLIENT_SUBDOMAIN=$2
        shift
        ;;
      --disable-web-terminal|disableWebTerminal) DISABLE_WEB_TERMINAL=1 ;;
      -*) ERROR "Unknown installer option" ;;
      *)
        [ "$PASSWORD_MODE" = explicit ] && [ -n "$1" ] && [ -z "$CLIENT_SUBDOMAIN" ] || ERROR "Use --client-subdomain NAME"
        CLIENT_SUBDOMAIN=$1
        ;;
    esac
    shift
  done
  if [ "$PASSWORD_MODE" = explicit ]; then
    local trimmed
    trimmed="${INSTALL_PASSWORD#"${INSTALL_PASSWORD%%[![:space:]]*}"}"
    trimmed="${trimmed%"${trimmed##*[![:space:]]}"}"
    case "$trimmed" in
      ""|web登录密码|web-login-password|'[Web_Login_Password]') ERROR "Omit the password or supply a private password through stdin" ;;
    esac
    [[ "$INSTALL_PASSWORD" != *$'\n'* && "$INSTALL_PASSWORD" != *$'\r'* && ${#trimmed} -ge 8 ]] || ERROR "Use at least eight characters on a single line"
  fi
  if [ -n "$CLIENT_SUBDOMAIN" ]; then
    [[ "$CLIENT_SUBDOMAIN" =~ ^[a-z0-9][a-z0-9-]{0,62}$ ]] || ERROR "Invalid Client subdomain"
  fi
}

prepare_init() {
  local help
  help=$("$1" init --help) || ERROR "Cannot inspect Client init options"
  INIT_ARGS=(init --router-url "$ROUTER" --owner-email "$OWNER")
  [ -z "$CLIENT_SUBDOMAIN" ] || INIT_ARGS+=(--client-subdomain "$CLIENT_SUBDOMAIN")
  if [ "$PASSWORD_MODE" = off ] && [[ "$help" == *--no-password* ]]; then
    INIT_ARGS+=(--no-password)
    return
  fi
  [[ "$help" == *--password-stdin* ]] || ERROR "This Client release is too old to install safely"
  if [ "$PASSWORD_MODE" = off ]; then
    # Older pinned Clients require a credential even for SSO. Generate one
    # per installation and discard it immediately after init.
    INSTALL_PASSWORD=$(od -An -N32 -tx1 /dev/urandom | tr -d '[:space:]')
    [[ "$INSTALL_PASSWORD" =~ ^[a-f0-9]{64}$ ]] || ERROR "Cannot generate a random legacy credential"
    PASSWORD_MODE=legacy
    YELLOW "This older Client requires a password. A random one will be discarded. Use Router to set your own."
  fi
  INIT_ARGS+=(--password-stdin)
}

run_init() {
  if [ "$PASSWORD_MODE" = off ]; then
    "$1" "${INIT_ARGS[@]}" </dev/null || ERROR "tokenswitch-client init failed"
  else
    printf '%s\n' "$INSTALL_PASSWORD" | "$1" "${INIT_ARGS[@]}" || ERROR "tokenswitch-client init failed"
  fi
  unset INSTALL_PASSWORD
}

export GITHUB_PROXY="https://gh-proxy.org"
SERVER_RELEASE="latest" # __TOKENSWITCH_CLIENT_RELEASE__

disable_web_terminal() {
  local conf="${HOME}/.tokenswitch-client/server.json"
  [ -f "${conf}" ] || ERROR "server.json was not created"
  sed -i 's/"enableWebTerminal"[[:space:]]*:[[:space:]]*true/"enableWebTerminal": false/g' "$conf" \
    && grep -q '"enableWebTerminal"[[:space:]]*:[[:space:]]*false' "$conf" \
    || ERROR "Unable to disable Web Terminal"
}

install_systemd_service() {
  command -v systemctl >/dev/null 2>&1 || return 1
  [ -d /run/systemd/system ] || return 1
  INFO "Installing systemd service for tokenswitch-client"
  local service_file="/etc/systemd/system/tokenswitch-client.service"
  local service_tmp
  service_tmp=$(mktemp) || ERROR "Unable to create systemd service temporary file"
  cat > "${service_tmp}" <<'EOF'
[Unit]
Description=tokenswitch-client
Wants=network-online.target
After=network-online.target

[Service]
Type=simple
User=root
Environment=HOME=/root
WorkingDirectory=/root
ExecStart=/usr/local/bin/tokenswitch-client
Restart=no
EOF
  install -m 0644 "${service_tmp}" "${service_file}" \
    || { rm -f "${service_tmp}"; ERROR "Unable to install systemd service"; }
  rm -f "${service_tmp}"
  systemctl daemon-reload || ERROR "Unable to reload systemd"
  systemctl disable tokenswitch-client.service >/dev/null 2>&1 || true
  systemctl reset-failed tokenswitch-client.service >/dev/null 2>&1 || true
  systemctl start tokenswitch-client.service || ERROR "Unable to start tokenswitch-client"
  SERVICE_MANAGER="systemd"
  return 0
}

install_openrc_service() {
  command -v rc-service >/dev/null 2>&1 || return 1
  command -v rc-update >/dev/null 2>&1 || return 1
  [ -d /etc/init.d ] || return 1
  INFO "Installing OpenRC service for tokenswitch-client"
  local service_file="/etc/init.d/tokenswitch-client"
  local service_tmp
  service_tmp=$(mktemp) || ERROR "Unable to create OpenRC service temporary file"
  cat > "${service_tmp}" <<'EOF'
#!/sbin/openrc-run

name="tokenswitch-client"
description="tokenswitch-client"
command="/usr/local/bin/tokenswitch-client"
command_user="root:root"
directory="/root"
command_background=true
pidfile="/run/tokenswitch-client.pid"

depend() {
  need net
  after firewall
}
EOF
  install -m 0755 "${service_tmp}" "${service_file}" \
    || { rm -f "${service_tmp}"; ERROR "Unable to install OpenRC service"; }
  rm -f "${service_tmp}"
  rc-update del tokenswitch-client default >/dev/null 2>&1 || true
  rc-service tokenswitch-client start || ERROR "Unable to start tokenswitch-client OpenRC service"
  SERVICE_MANAGER="openrc"
  return 0
}

start_tokenswitch_client() {
  SERVICE_MANAGER="nohup"
  if install_systemd_service; then
    return 0
  fi
  if install_openrc_service; then
    return 0
  fi
  YELLOW "No supported service manager found; using nohup fallback"
  nohup "/usr/local/bin/$binary" </dev/null >/dev/null 2>&1 &
}

main() {
parse_install_args "$@"
set --
[ "$EUID" = 0 ] || ERROR "Install the system service as root"
[ "$HOME" = /root ] && [ "${TOKENSWITCH_CLIENT_CONFIG_DIR:-/root/.tokenswitch-client}" = /root/.tokenswitch-client ] \
  || ERROR "Use root's default home and configuration directory for this system service"
if [ -e "$HOME/.tokenswitch-client/server.json" ] || [ -L "$HOME/.tokenswitch-client/server.json" ]; then
  ERROR "A Client configuration already exists. Start or upgrade that Client to preserve its identity and credentials."
fi

# check location
if [ -n "${TOKENSWITCH_CLIENT_PREPARED_BINARY:-}" ]; then
  countryCode="Prepared"
else
  countryCode=$(check_if_in_china)
fi
[ ".${countryCode}" = "." ] && ERROR "Get country location fail ..."
INFO "Location: ${countryCode}"

# environment
case "$(uname -m)" in
  x86_64|amd64)
    asset="tokenswitch-client-linux-amd64"
    ;;
  aarch64|arm64)
    asset="tokenswitch-client-linux-arm64"
    ;;
  *)
    ERROR "Unsupported CPU architecture: $(uname -m). Supported: x86_64/amd64 and aarch64/arm64."
    ;;
esac
releaseBase="https://github.com/Xiechengqi/tokenswitch-client/releases/download/${SERVER_RELEASE}"
downloadUrl="${releaseBase}/${asset}"
checksumUrl="${releaseBase}/${asset}.sha256"
if [ "${countryCode}" = "China" ]; then
  downloadUrl="${GITHUB_PROXY}/${downloadUrl}"
  checksumUrl="${GITHUB_PROXY}/${checksumUrl}"
fi
binary="tokenswitch-client"

# check process (exact name; avoid matching this script's own argv/cmdline)
if { command -v pgrep >/dev/null 2>&1 && pgrep -x "${binary}" >/dev/null 2>&1; } \
  || { command -v pidof >/dev/null 2>&1 && pidof "${binary}" >/dev/null 2>&1; }
then
[ -z "${TOKENSWITCH_CLIENT_PREPARED_BINARY:-}" ] || ERROR "tokenswitch-client is already running; allocation must be rechecked"
YELLOW "${binary} is running, exit installing ..."
exit 0
fi

mkdir -p /usr/local/bin

# Download and verify a staged binary before replacing the installed file.
command -v sha256sum >/dev/null 2>&1 || ERROR "sha256sum is required to verify tokenswitch-client"
download_dir=$(mktemp -d) || ERROR "Unable to create download temporary directory"
cleanup_download() {
  rm -rf "${download_dir}"
}
trap cleanup_download EXIT
if [ -n "${TOKENSWITCH_CLIENT_PREPARED_BINARY:-}" ]; then
  [ -f "${TOKENSWITCH_CLIENT_PREPARED_BINARY}" ] && [ ! -L "${TOKENSWITCH_CLIENT_PREPARED_BINARY}" ] \
    || ERROR "Prepared tokenswitch-client binary is missing"
  expected_checksum="${TOKENSWITCH_CLIENT_EXPECTED_SHA256:-}"
  printf '%s\n' "${expected_checksum}" | grep -E '^[0-9a-f]{64}$' >/dev/null \
    || ERROR "Prepared binary requires an expected checksum"
  printf '%s\n' "${TOKENSWITCH_CLIENT_EXPECTED_COMMIT:-}" | grep -E '^[0-9a-f]{40}$' >/dev/null \
    || ERROR "Prepared binary requires a complete expected commit"
  cp "${TOKENSWITCH_CLIENT_PREPARED_BINARY}" "${download_dir}/${asset}" \
    || ERROR "Unable to stage prepared binary"
else
INFO "Downloading tokenswitch-client release ${SERVER_RELEASE} (${asset})"
curl --fail --show-error --silent --location "${downloadUrl}" -o "${download_dir}/${asset}" \
  || ERROR "Unable to download tokenswitch-client release ${SERVER_RELEASE}"
curl --fail --show-error --silent --location "${checksumUrl}" -o "${download_dir}/${asset}.sha256" \
  || ERROR "Unable to download checksum for tokenswitch-client release ${SERVER_RELEASE}"
expected_checksum=$(awk '
  NF { checksum=tolower($1); lines++ }
  END {
    if (lines != 1) exit 1
    print checksum
  }
' "${download_dir}/${asset}.sha256") \
  || ERROR "tokenswitch-client checksum file must contain exactly one digest"
printf '%s\n' "${expected_checksum}" | grep -E '^[0-9a-f]{64}$' >/dev/null \
  || ERROR "tokenswitch-client checksum file contains an invalid digest"
fi
actual_checksum_output=$(sha256sum "${download_dir}/${asset}") \
  || ERROR "Unable to calculate tokenswitch-client checksum"
actual_checksum=$(printf '%s\n' "${actual_checksum_output}" | awk '{print tolower($1)}')
[ "${actual_checksum}" = "${expected_checksum}" ] \
  || ERROR "tokenswitch-client checksum verification failed"
chmod +x "${download_dir}/${asset}" || ERROR "Unable to mark staged tokenswitch-client executable"
"${download_dir}/${asset}" -V >/dev/null \
  || ERROR "Staged tokenswitch-client binary failed its version sanity check"

if [ "${SERVER_RELEASE}" != "latest" ] || [ -n "${TOKENSWITCH_CLIENT_EXPECTED_COMMIT:-}" ]; then
  version_json=$("${download_dir}/${asset}" version --json 2>/dev/null) \
    || ERROR "Unable to read staged tokenswitch-client build metadata"
  actual_name=$(printf '%s\n' "${version_json}" | awk -F '"' '/^[[:space:]]*"name"[[:space:]]*:/ { value=$4; count++ } END { if(count!=1) exit 1; print value }') \
    || ERROR "Staged binary has no unique product name"
  [ "${actual_name}" = "tokenswitch-client" ] || ERROR "Staged binary is not tokenswitch-client"
  actual_target=$(printf '%s\n' "${version_json}" | awk -F '"' '/^[[:space:]]*"target"[[:space:]]*:/ { value=$4; count++ } END { if(count!=1) exit 1; print value }') \
    || ERROR "Staged binary has no unique build target"
  case "${asset}:${actual_target}" in
    tokenswitch-client-linux-amd64:x86_64-*linux*|tokenswitch-client-linux-arm64:aarch64-*linux*) ;;
    *) ERROR "Staged binary target does not match the Host architecture" ;;
  esac
  actual_commit=$(printf '%s\n' "${version_json}" | awk -F '"' '
    /^[[:space:]]*"commitId"[[:space:]]*:/ {
      commit=tolower($4)
      matches++
    }
    END {
      if (matches != 1) exit 1
      print commit
    }
  ') || ERROR "Staged tokenswitch-client build metadata has no unique commitId"
  printf '%s\n' "${actual_commit}" | grep -E '^[0-9a-f]{7,40}$' >/dev/null \
    || ERROR "Staged tokenswitch-client build metadata contains an invalid commitId"
  expected_commit="${TOKENSWITCH_CLIENT_EXPECTED_COMMIT:-${SERVER_RELEASE}}"
  case "${actual_commit}" in
    "${expected_commit}"*) ;;
    *) ERROR "Staged tokenswitch-client commit (${actual_commit:-unknown}) does not match release ${SERVER_RELEASE}" ;;
  esac
fi

prepare_init "$download_dir/$asset"
installed_stage=$(mktemp "/usr/local/bin/.tokenswitch-client.XXXXXX") || ERROR "Unable to stage installed binary"
install -m 0755 "${download_dir}/${asset}" "${installed_stage}" \
  && mv -f "${installed_stage}" "/usr/local/bin/${binary}" \
  || { rm -f "${installed_stage}"; ERROR "Unable to install tokenswitch-client"; }
cleanup_download
trap - EXIT
"/usr/local/bin/$binary" -V || ERROR "Installed Client version check failed"

# start
INFO "Client Owner Email: ${OWNER}"
[ "$PASSWORD_MODE" != off ] || INFO "Client sign-in: Router console. Local password login is disabled."
INFO "Client Register To Router: ${ROUTER}"
[ ".${CLIENT_SUBDOMAIN}" != "." ] && INFO "Client Subdomain: ${CLIENT_SUBDOMAIN}"
[ "${DISABLE_WEB_TERMINAL}" -eq 1 ] && INFO "Web Terminal: disabled"
if [ -z "${TOKENSWITCH_CLIENT_PREPARED_BINARY:-}" ]; then
  YELLOW "Starting the installation in 3 seconds ..." && sleep 3
fi

run_init "/usr/local/bin/$binary"
[ "${DISABLE_WEB_TERMINAL}" -eq 1 ] && disable_web_terminal
start_tokenswitch_client
INFO "Client process manager: ${SERVICE_MANAGER} (manual restart policy)"
YELLOW "Open $ROUTER and select this Client's console. You can set a separate password in Settings."
}

if [[ -z "$INSTALLER_SOURCE" || "$INSTALLER_SOURCE" = "$0" ]]; then
  main "$@"
fi
