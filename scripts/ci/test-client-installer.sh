#!/usr/bin/env bash
# Exercise the real argument parser and init adapter without installing a
# service, accessing the network or touching the operator's configuration.
set -euo pipefail
cd "$(dirname "$0")/../.."
source ./install-client.sh
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
base=(https://router.example/ "o'wner+vps@example.com")
secret='not a command $(false) *'
mock_client() {
  if [[ $* == 'init --help' ]]; then
    echo "$help_flags"
    return
  fi
  printf '%s\n' "$@" >"$temp/argv"
  cat >"$temp/input"
}
exercise() {
  parse_install_args "${base[@]}" "$@"
  prepare_init mock_client
  run_init mock_client
  [[ ! -v INSTALL_PASSWORD ]]
}
reject() {
  if (exercise "$@") >"$temp/log" 2>&1; then
    echo "Unexpectedly accepted invalid installer argument" >&2
    exit 1
  fi
  ! grep -Fq "$secret" "$temp/log" || exit 1
}

help_flags='--password-stdin --no-password'
exercise --client-subdomain node123 --disable-web-terminal
[[ $DISABLE_WEB_TERMINAL == 1 && ! -s "$temp/input" ]]
diff -u <(printf '%s\n' init --router-url https://router.example --owner-email "${base[1]}" --client-subdomain node123 --no-password) "$temp/argv"
reject --set-password
reject --password-stdin <<<"$secret"
reject "$secret" node123 disableWebTerminal
reject --password "$secret"
reject --unknown-flag
reject --client-subdomain
reject --client-subdomain foo --client-subdomain bar
reject --client-subdomain 'bad domain'
help_flags='--password-stdin'
reject
summary_client() {
  if [[ "$*" == 'init --help' ]]; then echo '--install-summary --no-password --password-stdin'; return; fi
  if [[ "$*" == 'config installation-status' ]]; then echo queued; return; fi
  [[ "$*" == *--install-summary* ]]
  cat >"$temp/input"
  echo 'clientUrl=https://figode.router.example/'
  echo "claimStatus=${test_claim:-claimed}"
  echo 'notificationStatus=pending'
  [[ "$*" == *--no-password* ]]
}
client_service_running() { return 0; }
curl() {
  [[ "${!#}" == 'https://figode.router.example/web-api/auth/methods' ]] || return 1
  echo '{"methods":["email"],"activationPending":true}'
}
SERVICE_MANAGER=mock
for mode in off; do
  parse_install_args https://router.example OWNER@example.com

  prepare_init summary_client
  run_init summary_client >"$temp/log"
  print_install_summary >>"$temp/log"
  grep -q 'https://figode.router.example/' "$temp/log"
  grep -q '已就绪' "$temp/log"
  grep -q 'Router 已接收通知请求' "$temp/log"
  grep -q '验证码' "$temp/log"
  ! grep -Fq "$secret" "$temp/log" || exit 1
  [[ ! -v INSTALL_PASSWORD && ! -v DISPLAY_PASSWORD ]]
done
test_claim=skipped
parse_install_args https://router.example OWNER@example.com
prepare_init summary_client
run_init summary_client >"$temp/log"
print_install_summary >>"$temp/log"
grep -q '域名尚未绑定' "$temp/log"
! grep -q 'figode.router.example' "$temp/log" || exit 1
echo 'Client installer contracts passed'
