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
exercise --password-stdin <<<"$secret" >"$temp/log"
diff -u <(printf '%s\n' "$secret") "$temp/input"
grep -qx -- --password-stdin "$temp/argv"
! grep -Fq "$secret" "$temp/log" "$temp/argv" || exit 1
exercise "$secret" node123 disableWebTerminal >"$temp/log"
[[ $DISABLE_WEB_TERMINAL == 1 && $CLIENT_SUBDOMAIN == node123 ]]
diff -u <(printf '%s\n' "$secret") "$temp/input"
! grep -Fq "$secret" "$temp/log" "$temp/argv" || exit 1

for invalid in '' 'web登录密码' ' web-login-password ' '[Web_Login_Password]' short --unknown-flag; do
  reject "$invalid"
  if [[ $invalid != --* ]]; then reject --password-stdin <<<"$invalid"; fi
done
reject --password-stdin </dev/null
reject "$secret" --password-stdin <<<"$secret"
reject --client-subdomain
reject --client-subdomain foo --client-subdomain bar
reject --client-subdomain 'bad domain'
# The curl | bash form cannot also use stdin to read a password.
if bash -s -- "${base[@]}" --password-stdin <install-client.sh >"$temp/log"; then exit 1; fi
grep -q 'Download the script' "$temp/log"

help_flags='--password-stdin'
exercise >"$temp/log"
grep -Eq '^[0-9a-f]{64}$' "$temp/input"
grep -qx -- --password-stdin "$temp/argv"
! grep -Fqf "$temp/input" "$temp/log" "$temp/argv" || exit 1
cp "$temp/input" "$temp/previous"
exercise >/dev/null
! cmp -s "$temp/input" "$temp/previous" || exit 1
help_flags='--password'
reject
reject "$secret"
echo 'Client installer contracts passed'
