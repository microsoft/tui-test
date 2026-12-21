#!/usr/bin/env bash
set -euo pipefail

ref=refs/tags/nightly
remote_ref() { git ls-remote --refs origin "$ref" | cut -f1; }
previous=$(remote_ref)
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

push_attempted=false
publish_attempted=false
restore_release=false
retire_backup() {
  if [[ -n "$backup" ]]; then
    # Delete only the old GitHub release, never its immutable Go module tag.
    gh release delete "$backup" --yes || echo "::warning::Nightly is live; previous release remains at $backup"
  fi
}
rollback() {
  trap - ERR INT TERM
  # A transport error does not tell us whether the server applied the write.
  # Leave both releases available for recovery if the state cannot be verified.
  if $publish_attempted; then
    state=$(gh api "repos/{owner}/{repo}/releases/$draft_id" --jq '[.tag_name, (.draft|tostring)] | join(":")') || exit 1
    if [[ "$state" == nightly:false ]]; then
      retire_backup
      exit 0
    fi
  fi
  if $push_attempted; then
    current=$(remote_ref) || exit 1
    if [[ "$current" == "$commit" && "$current" != "$previous" ]]; then
      git push --force-with-lease="$ref:$commit" origin "$previous:$ref" || {
        current=$(remote_ref) && [[ "$current" == "$previous" ]] || exit 1
      }
    elif [[ "$current" != "$previous" ]]; then
      echo "Another writer moved $ref; refusing to restore it" >&2
      exit 1
    fi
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
push_attempted=true
git push --force-with-lease="$ref:$previous" origin "HEAD:$ref"
publish_attempted=true
gh release edit "$draft" --tag nightly --verify-tag --target "$commit" --draft=false --prerelease --latest=false
trap - ERR INT TERM
retire_backup
