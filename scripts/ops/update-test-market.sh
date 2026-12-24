#!/usr/bin/env bash
# Only the existing isolated LAN test stack. Never runs deploy/reset.sh.
set -euo pipefail
umask 077
cd "$(dirname "$0")/../.."
host=192.168.1.88
base=/data/tokenswitch-test
client=${TOKENSWITCH_CLIENT_ROOT:-"$PWD/../tokenswitch-client"}
mode=${1:-both}
case "$mode" in
  both|router|client|build-web|check) [[ $# -le 1 ]] || exit 2 ;;
  upstream) [[ $# == 2 && -f $2 ]] || { echo "upstream requires a local fixture file" >&2; exit 2; } ;;
  *) echo "usage: $0 [both|router|client|build-web|check|upstream FILE]" >&2; exit 2 ;;
esac
if [[ $mode == both || ( $mode == client && -z ${TOKENSWITCH_TEST_CLIENT_BIN:-} ) ]]; then
  [[ -f $client/Cargo.toml && -f $client/scripts/smoke/share-market-golden-path.py ]] || {
    echo "Set TOKENSWITCH_CLIENT_ROOT to the tokenswitch-client checkout." >&2
    exit 2
  }
fi
ssh_opts=(-o BatchMode=yes -o StrictHostKeyChecking=yes -o UpdateHostKeys=no -o ConnectTimeout=10)
export RSYNC_RSH="ssh ${ssh_opts[*]}"
remote() { ssh "${ssh_opts[@]}" "$host" "$@"; }
stage=$(remote "test -x $base/bin/tokenswitch-router && test -f $base/data/Caddyfile && mktemp -d $base/build/release.XXXXXXXX")
[[ "$stage" =~ ^/data/tokenswitch-test/build/release\.[a-zA-Z0-9]{8}$ ]]
local_stage=$(mktemp -d)
cleanup() {
  rm -rf -- "$local_stage"
  remote "rm -rf -- '$stage'" || true
}
trap cleanup EXIT

# Build in a new directory so old routes cannot survive. Only transfer
# frontend build inputs. Leave credentials, DBs and session transcripts out.
build_web() {
  rsync -aR frontend/{app,assets,components,lib,public,scripts,next-env.d.ts,next.config.mjs,package.json,package-lock.json,postcss.config.mjs,tokens.css,tsconfig.json} "$host:$stage/"
  remote "cd '$stage/frontend' && bash -se" <<'REMOTE'
root=/data/tokenswitch-test
export PATH="$root/bin:$PATH" LD_LIBRARY_PATH="$root/bin" NEXT_TELEMETRY_DISABLED=1
if cmp -s package-lock.json "$root/build/frontend/package-lock.json"; then
  cp -a --reflink=auto "$root/build/frontend/node_modules" .
else
  npm ci --no-audit --no-fund
fi
node scripts/raster-flags.mjs
node node_modules/next/dist/bin/next build
node scripts/stamp-ui-build-id.mjs
CHROME_BIN=/usr/bin/google-chrome node scripts/token-market-browser-test.mjs --styles
test -s out/token-market/index.html
REMOTE
  rsync -a --delete "$host:$stage/frontend/out/" frontend/out/
}
if [[ $mode == build-web ]]; then
  build_web
  exit 0
fi
if [[ $mode == both || $mode == router ]]; then
  if [[ -z ${TOKENSWITCH_TEST_ROUTER_BIN:-} ]]; then
    npm --prefix frontend run audit:ui-contrast
    npm --prefix frontend run test:token-market
    build_web
    cargo build --locked --features reqwest/rustls-tls-native-roots --bin tokenswitch-router
  fi
  strip --strip-debug -o "$local_stage/tokenswitch-router" "${TOKENSWITCH_TEST_ROUTER_BIN:-${CARGO_TARGET_DIR:-target}/debug/tokenswitch-router}"
fi
if [[ $mode == both || $mode == client ]]; then
  if [[ -z ${TOKENSWITCH_TEST_CLIENT_BIN:-} ]]; then
    (cd "$client" && npm --prefix web-src run typecheck && npm --prefix web-src run build &&
      cargo build --locked --bin tokenswitch-client)
  fi
  client_target=${CARGO_TARGET_DIR:-target}
  [[ "$client_target" = /* ]] || client_target="$client/$client_target"
  strip --strip-debug -o "$local_stage/tokenswitch-client" "${TOKENSWITCH_TEST_CLIENT_BIN:-$client_target/debug/tokenswitch-client}"
fi
if [[ $mode == upstream ]]; then
  python3 -B -c 'import ast,sys; ast.parse(open(sys.argv[1]).read())' "$2"
  cp -- "$2" "$local_stage/tokenswitch-upstream"
fi
sha256sum schema/[0-9]*.sql > "$local_stage/migrations.sha256"
cp scripts/ops/test-market-release.py "$local_stage/"
if [[ $mode != check ]]; then
  chmod 755 "$local_stage"/tokenswitch-*
  (cd "$local_stage" && sha256sum tokenswitch-* > binaries.sha256)
  if [[ $mode == both ]]; then
    # Exercise the exact files that will go live with entirely disposable data.
    unshare --net bash -euc 'ip link set lo up; python3 -B "$1" --token-market \
      --router-bin "$2/tokenswitch-router" --client-bin "$2/tokenswitch-client" \
      --evidence "$2/acceptance.json"' -- "$client/scripts/smoke/share-market-golden-path.py" "$local_stage"
    rm -- "$local_stage/acceptance.json"
  fi
fi
rsync -a "$local_stage/" "$host:$stage/"
remote "cd '$stage' && flock -n '$base/build/update.lock' python3 -B test-market-release.py '$mode'"
