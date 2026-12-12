#!/usr/bin/env bash
set -euo pipefail

ref=refs/tags/nightly
previous=$(git ls-remote --refs origin "$ref" | cut -f1)
if [[ -n "$previous" ]]; then
  git fetch --no-tags origin "$ref"
  previous_version=$(git show FETCH_HEAD:bindings/js/package.json | node -p "JSON.parse(require('node:fs').readFileSync(0)).version")
  if [[ "$previous_version" =~ -nightly\.([0-9]+)$ ]] && (( BASH_REMATCH[1] > GITHUB_RUN_NUMBER )); then
    echo "A newer nightly ($previous_version) is already published; not moving the tag backwards." >&2
    exit 1
  fi
fi

commit=$(git rev-parse HEAD)
draft="nightly-staging-$GITHUB_RUN_ID-$GITHUB_RUN_ATTEMPT"
notes="Built from $GITHUB_SHA.

| Package | Install this nightly |
| --- | --- |
| npm | \`npm install @microsoft/tui-test@nightly\` |
| Python | \`pip install tui-test==${RELEASE_TAG/-nightly./.dev}\` |
| Rust | \`cargo add tui-test-rs@=$RELEASE_TAG\` |
| Go | \`go get github.com/microsoft/tui-test/bindings/go@v$RELEASE_TAG\` |"

# Upload everything before retiring yesterday's release. Reusing the release
# with --clobber would leave assets whose names include yesterday's version.
trap 'gh release delete "$draft" --yes >/dev/null 2>&1 || :' ERR
gh release create "$draft" --draft --prerelease --latest=false --target "$commit" \
  --title "Nightly ($RELEASE_TAG)" --notes "$notes" artifacts/*
git push --force-with-lease="$ref:$previous" origin "HEAD:$ref"
if gh release view nightly >/dev/null 2>&1; then
  gh release delete nightly --yes
fi
gh release edit "$draft" --tag nightly --verify-tag --target "$commit" --draft=false --prerelease --latest=false
