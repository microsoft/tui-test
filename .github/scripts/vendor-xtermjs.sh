#!/usr/bin/env bash
# Re-vendor the xterm.js bundles in crates/tui-test/assets/xtermjs.
#
#   vendor-xtermjs.sh            re-fetch the versions pinned.json already names
#   vendor-xtermjs.sh --latest   bump pinned.json to the latest releases first
#
# The bundles are checked into the repository so that building tui-test needs
# neither Node nor a network. This script is how they are updated.
set -euo pipefail

assets="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/crates/tui-test/assets/xtermjs"
pinned="$assets/pinned.json"

if [ "${1:-}" = "--latest" ]; then
  headless="$(npm view @xterm/headless version)"
  unicode11="$(npm view @xterm/addon-unicode11 version)"
  clipboard="$(npm view @xterm/addon-clipboard version)"
  jq -n --arg h "$headless" --arg u "$unicode11" --arg c "$clipboard" \
    '{"@xterm/headless": $h, "@xterm/addon-unicode11": $u, "@xterm/addon-clipboard": $c}' > "$pinned"
else
  headless="$(jq -r '."@xterm/headless"' "$pinned")"
  unicode11="$(jq -r '."@xterm/addon-unicode11"' "$pinned")"
  clipboard="$(jq -r '."@xterm/addon-clipboard"' "$pinned")"
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
(
  cd "$work"
  npm pack "@xterm/headless@$headless" "@xterm/addon-unicode11@$unicode11" \
    "@xterm/addon-clipboard@$clipboard" >/dev/null 2>&1
  tar xzOf "xterm-headless-$headless.tgz" package/lib-headless/xterm-headless.js \
    > "$assets/xterm-headless.js"
  tar xzOf "xterm-addon-unicode11-$unicode11.tgz" package/lib/addon-unicode11.js \
    > "$assets/addon-unicode11.js"
  tar xzOf "xterm-addon-clipboard-$clipboard.tgz" package/lib/addon-clipboard.js \
    > "$assets/addon-clipboard.js"
)

echo "Vendored @xterm/headless@$headless, @xterm/addon-unicode11@$unicode11, and @xterm/addon-clipboard@$clipboard."
echo
echo "Next:"
echo "  cargo test -p tui-test-rs --features xtermjs"
echo "  re-measure the emoji width table in $assets/README.md"
echo "  re-check each package's LICENSE, which carry separate notices,"
echo "  and the js-base64 version bundled in addon-clipboard.js"
