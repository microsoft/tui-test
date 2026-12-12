import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { createFixture, scripts } from "./release-fixtures.mjs";
import { nightlyVersions, prepareNightly } from "./stamp-nightly.mjs";
import { verifyGoVersion, GO_VERSION_FILES } from "./verify-go-version.mjs";
import { releaseMetadata } from "./package-native.mjs";

test("nightlies target the next patch after stable or the current beta's release", () => {
  assert.deepEqual(nightlyVersions("1.2.9", "42"), { version: "1.2.10-nightly.42", python: "1.2.10.dev42" });
  assert.deepEqual(nightlyVersions("1.3.0-beta.2", "43"), { version: "1.3.0-nightly.43", python: "1.3.0.dev43" });
  assert.throws(() => nightlyVersions("1.3.0-nightly.42", "43"));
  assert.throws(() => nightlyVersions("1.2.3", "01"));
});

test("nightly package and runtime versions agree without changing dependency versions", t => {
  const { root } = createFixture(t);
  const write = (name, value) => {
    fs.mkdirSync(path.dirname(path.join(root, name)), { recursive: true });
    fs.writeFileSync(path.join(root, name), value);
  };
  const read = name => fs.readFileSync(path.join(root, name), "utf8");
  write("Cargo.toml", '[workspace.package]\nversion = "1.2.3"\n[workspace.dependencies]\ndep = "1.2.3"\n');
  write("bindings/js/package-lock.json", '{"version":"1.2.3","packages":{"":{"version":"1.2.3"},"node_modules/dep":{"version":"1.2.3"}}}');
  write("bindings/js/src/version.ts", 'export const VERSION = "1.2.3";');
  write("bindings/python/pyproject.toml", '[project]\nversion = "1.2.3"');
  write("bindings/python/src/tui_test/_config.py", 'VERSION = "1.2.3"');
  for (const name of GO_VERSION_FILES) write(name, "go get github.com/microsoft/tui-test/bindings/go@v1.2.3");
  const version = prepareNightly(root, "42");
  assert.equal(releaseMetadata(root).version, version);
  assert.equal(read("Cargo.toml"), `[workspace.package]\nversion = "${version}"\n[workspace.dependencies]\ndep = "1.2.3"\n`);
  const lock = JSON.parse(read("bindings/js/package-lock.json"));
  assert.deepEqual([lock.version, lock.packages[""].version, lock.packages["node_modules/dep"].version], [version, version, "1.2.3"]);
  assert.equal(read("bindings/js/src/version.ts"), `export const VERSION = "${version}";`);
  assert.equal(read("bindings/python/pyproject.toml"), '[project]\nversion = "1.2.4.dev42"');
  assert.equal(read("bindings/python/src/tui_test/_config.py"), 'VERSION = "1.2.4.dev42"');
  verifyGoVersion(root, version);
});

test("promotion stages all assets before replacing nightly and never replaces a newer run", t => {
  const { root } = createFixture(t);
  const remote = path.join(root, "remote.git");
  const git = (...args) => execFileSync("git", args, { cwd: root, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim();
  git("init", "-q", "-b", "main");
  git("config", "user.name", "test");
  git("config", "user.email", "test@example.com");
  git("config", "commit.gpgsign", "false");
  git("init", "--bare", remote);
  git("remote", "add", "origin", remote);
  fs.writeFileSync(path.join(root, "artifacts", "cli.zip"), "");
  const log = path.join(root, "gh.log");
  // Use real Git refs but never contact GitHub.
  fs.writeFileSync(path.join(root, "mock-gh.sh"), `
gh() {
  printf '%s %s %s\\n' "$1" "$2" "$3" >> gh.log
  case "$2" in
    create) [[ "$*" == *"artifacts/cli.zip"* && "$*" == *"--draft"* && -z "$FAIL_UPLOAD" ]] ;;
    view) test -f published ;;
    edit) [[ "$*" == *"--tag nightly"* && "$*" == *"--prerelease"* && "$*" == *"--latest=false"* ]] && touch published ;;
    delete) if [[ "$3" == nightly ]]; then rm published; fi ;;
  esac
}
`);
  const promote = (run, failUpload = false) => {
    const version = `1.2.4-nightly.${run}`;
    fs.writeFileSync(path.join(root, "bindings/js/package.json"), JSON.stringify({ version }));
    git("add", "bindings/js/package.json");
    git("commit", "-qm", version);
    fs.writeFileSync(log, "");
    return spawnSync("bash", [path.join(scripts, "promote-nightly.sh")], {
      cwd: root, encoding: "utf8", env: { ...process.env, BASH_ENV: "./mock-gh.sh", RELEASE_TAG: version,
        GITHUB_SHA: git("rev-parse", "HEAD"), GITHUB_RUN_NUMBER: String(run), GITHUB_RUN_ID: String(run),
        GITHUB_RUN_ATTEMPT: "1", FAIL_UPLOAD: failUpload ? "1" : "" },
    });
  };
  const ref = () => git("--git-dir", remote, "rev-parse", "refs/tags/nightly");
  let result = promote(40);
  assert.equal(result.status, 0, result.stderr);
  const first = ref();
  assert.equal(first, git("rev-parse", "HEAD"));
  result = promote(41, true);
  assert.notEqual(result.status, 0);
  assert.equal(ref(), first);
  assert.doesNotMatch(fs.readFileSync(log, "utf8"), /release delete nightly\n/);
  result = promote(42);
  assert.equal(result.status, 0, result.stderr);
  assert.match(fs.readFileSync(log, "utf8"), /create nightly-staging-42-1[\s\S]+delete nightly\nrelease edit nightly-staging-42-1/);
  const newest = ref();
  assert.equal(newest, git("rev-parse", "HEAD"));
  result = promote(39);
  assert.notEqual(result.status, 0);
  assert.equal(ref(), newest);
  assert.equal(fs.readFileSync(log, "utf8"), "");
});
