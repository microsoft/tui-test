#!/usr/bin/env bash
set -euo pipefail

ref=refs/tags/nightly
previous=$(git ls-remote --refs origin "$ref" | cut -f1)
backup=
previous_id=
if [[ -n "$previous" ]]; then
  git fetch --no-tags origin "$ref"
  previous_version=$(git show FETCH_HEAD:bindings/js/package.json | node -p "JSON.parse(require('node:fs').readFileSync(0)).version")
  if [[ "$previous_version" =~ -nightly\.([0-9]+)$ ]] && (( BASH_REMATCH[1] > GITHUB_RUN_NUMBER )); then
    echo "A newer nightly ($previous_version) is already published; not moving the tag backwards." >&2
    exit 1
  fi
  backup="bindings/go/v$previous_version"
  previous_id=$(gh release view nightly --json databaseId --jq .databaseId)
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

ref_moved=false
restore_release=false
rollback() {
  trap - ERR INT TERM
  if $ref_moved; then
    git push --force-with-lease="$ref:$commit" origin "$previous:$ref" || exit 1
  fi
  if $restore_release; then
    gh api --method PATCH "repos/{owner}/{repo}/releases/$previous_id" \
      -f tag_name=nightly -f make_latest=false --silent || exit 1
  fi
  gh release delete "$draft" --yes >/dev/null 2>&1 || :
  exit 1
}
trap rollback ERR INT TERM
gh release create "$draft" --draft --prerelease --latest=false --target "$commit" \
  --title "Nightly ($RELEASE_TAG)" --notes "$notes" artifacts/*
draft_id=$(gh release view "$draft" --json databaseId --jq .databaseId)
if [[ -n "$backup" ]]; then
  # Park the previous release, with all its assets, on its existing Go tag.
  restore_release=true
  gh release edit nightly --tag "$backup" --verify-tag --latest=false
fi
git push --force-with-lease="$ref:$previous" origin "HEAD:$ref"
ref_moved=true
if ! gh release edit "$draft" --tag nightly --verify-tag --target "$commit" --draft=false --prerelease --latest=false; then
  # A lost response after a successful publish is not a reason to roll back.
  live_id=$(gh release view nightly --json databaseId --jq .databaseId 2>/dev/null || :)
  [[ "$live_id" == "$draft_id" ]] || rollback
fi
trap - ERR INT TERM
if [[ -n "$backup" ]]; then
  # Delete only the old GitHub release, never its immutable Go module tag.
  gh release delete "$backup" --yes || echo "::warning::Nightly is live; previous release remains at $backup"
fi
