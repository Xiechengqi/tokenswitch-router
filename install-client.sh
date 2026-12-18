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
}

parse_install_args() {
  [ "$#" -ge 2 ] || { USAGE; exit 1; }
  ROUTER=${1%/}
  OWNER=${2,,}
  shift 2
  [[ "$ROUTER" =~ ^https?://[a-zA-Z0-9.-]+(:[0-9]+)?$ ]] || ERROR "Invalid Router URL"
  [[ "$OWNER" =~ ^[^@[:space:]]+@[^@[:space:]]+$ ]] || ERROR "Enter the email of the Router account that should own this Client"
  CLIENT_SUBDOMAIN=""
  DISABLE_WEB_TERMINAL=0
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --client-subdomain)
        [ "$#" -ge 2 ] && [ -n "$2" ] && [ -z "$CLIENT_SUBDOMAIN" ] || ERROR "Specify one Client subdomain"
        CLIENT_SUBDOMAIN=$2
        shift
        ;;
      --disable-web-terminal|disableWebTerminal) DISABLE_WEB_TERMINAL=1 ;;
      *) ERROR "Unknown option. Installation passwords are not supported; sign in at the Client URL with your TokenSwitch account." ;;
    esac
    shift
  done
  if [ -n "$CLIENT_SUBDOMAIN" ]; then
    [[ "$CLIENT_SUBDOMAIN" =~ ^[a-z0-9][a-z0-9-]{0,62}$ ]] || ERROR "Invalid Client subdomain"
  fi
}

prepare_init() {
  local help
  help=$("$1" init --help) || ERROR "Cannot inspect Client init options"
  INIT_ARGS=(init --router-url "$ROUTER" --owner-email "$OWNER")
  STATUS_BINARY=""
  if [[ "$help" == *--install-summary* ]]; then
    INIT_ARGS+=(--install-summary)
    STATUS_BINARY=$1
  fi
  [ -z "$CLIENT_SUBDOMAIN" ] || INIT_ARGS+=(--client-subdomain "$CLIENT_SUBDOMAIN")
  [[ "$help" == *--no-password* ]] || ERROR "This Client release does not support passwordless installation"
  INIT_ARGS+=(--no-password)
}

run_init() {
  local result line slug
  if [[ -n "${STATUS_BINARY:-}" ]]; then STATUS_BINARY=$1; fi
  CLIENT_URL=""
  CLAIM_PENDING=false
  MAIL_STATUS=unknown
  result=$("$1" "${INIT_ARGS[@]}" </dev/null) || ERROR "tokenswitch-client init failed"
  while IFS= read -r line; do
    case "$line" in
      clientUrl=*) CLIENT_URL=${line#*=} ;;
      claimStatus=claimed) ;;
      claimStatus=*) CLAIM_PENDING=true ;;
      passwordConfigured=true) ERROR "Unexpected password configuration. Check your Client release." ;;
      notificationStatus=*) MAIL_STATUS=${line#*=} ;;
      *"client subdomain="*)
        slug=${line##*client subdomain=}
        if [[ "$slug" =~ ^[a-z0-9-]+$ ]]; then
          CLIENT_URL="${ROUTER%%://*}://$slug.${ROUTER#*://}/"

        fi ;;
      "setup completion email status: "*) MAIL_STATUS=${line##*: } ;;
      "warning:"*) YELLOW "$line" ;;
    esac
  done <<<"$result"
  # An unclaimed hostname can still belong to a different installation.
  if [[ $CLAIM_PENDING == true ]]; then CLIENT_URL=""; fi
}

client_service_running() {
  case "$SERVICE_MANAGER" in
    systemd) systemctl is-active --quiet tokenswitch-client.service ;;
    openrc) rc-service tokenswitch-client status >/dev/null 2>&1 ;;
    nohup) kill -0 "$CLIENT_PID" 2>/dev/null ;;
  esac
}

print_install_summary() {
  local response delay ready=false
  if [[ -n "$CLIENT_URL" ]]; then
    for delay in 0 1 2 3 4; do
      sleep "$delay"
      client_service_running || ERROR "Client 服务启动失败，请检查 $SERVICE_MANAGER 日志"
      response=$(curl -qfsS --max-time 4 --max-filesize 16384 "${CLIENT_URL}web-api/auth/methods" 2>/dev/null) || continue
      response=${response//[[:space:]]/}
      if [[ "$response" == *'"methods"'* && "$response" == *'"email"'* && \
        ( "$response" == *'"activationPending":true'* || "$response" == *'"ownerEmail":"'"$OWNER"'"'* ) ]]; then
        ready=true
        break
      fi
    done
  fi
  client_service_running || ERROR "Client 服务启动失败，请检查 $SERVICE_MANAGER 日志"
  printf '\nTokenSwitch Client 已安装 · %s\n' "$SERVICE_MANAGER"
  printf 'Client URL    %s\n登录邮箱      %s\n' "${CLIENT_URL:-请从 Router 控制台查看}" "$OWNER"
  printf '登录方式      打开 Client URL，在 Router 用 TokenSwitch 账号登录（邮箱验证码或密码）。\n'
  if [[ "${CLAIM_PENDING:-false}" == true ]]; then
    printf '公网访问      域名尚未绑定，请等待绑定完成后，从安装邮件或 Router 控制台确认地址。\n'
  elif [[ "$ready" == true ]]; then
    printf '公网访问      已就绪\n'
  else
    printf '公网访问      暂未确认，请稍后重试或检查 Router 连接和 DNS。\n'
  fi
  if [[ -n "${STATUS_BINARY:-}" ]]; then
    local updated_status
    updated_status=$("$STATUS_BINARY" config installation-status </dev/null 2>/dev/null) && MAIL_STATUS=$updated_status
  fi
  case "$MAIL_STATUS" in
    queued|already_recorded|acknowledged) printf '安装邮件      Router 已接收通知请求\n' ;;
    suppressed_disabled) printf '安装邮件      未启用，请保存访问地址\n' ;;
    terminal_failed) printf '安装邮件      提交失败，请保存访问地址\n' ;;
    pending|waiting_for_claim) printf '安装邮件      等待后台提交，请保存访问地址\n' ;;
    *) printf '安装邮件      状态未知，请保存访问地址\n' ;;
  esac
  printf '登录后可添加供应商，开启分享并通过「连接」获取 API 和 Key。\n'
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
  CLIENT_PID=$!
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
print_install_summary
}

if [[ -z "$INSTALLER_SOURCE" || "$INSTALLER_SOURCE" = "$0" ]]; then
  main "$@"
fi
