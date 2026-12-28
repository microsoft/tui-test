import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const workflow = fs.readFileSync(path.join(root, ".github/workflows/release.yml"), "utf8");
const script = workflow.split("  update-homebrew:\n")[1]
  .split("        run: |\n").at(-1).replace(/^ {10}/gm, "");

function fixture(t) {
  fs.mkdirSync(path.join(root, "target"), { recursive: true });
  const cwd = fs.mkdtempSync(path.join(root, "target/homebrew-pr-test-"));
  t.after(() => fs.rmSync(cwd, { recursive: true, force: true }));
  const remote = path.join(cwd, "remote.git");
  const mock = path.join(cwd, "mock");
  const calls = path.join(cwd, "gh-calls.json");
  const summary = path.join(cwd, "summary.md");
  const git = (...args) => execFileSync("git", args, {
    cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"],
  }).trim();
  git("init", "-q", "-b", "main");
  const identity = script.split("\n").filter(line => line.startsWith("git config user.")).join("\n");
  assert.ok(identity, "workflow automation identity is missing");
  execFileSync("bash", ["-ec", identity], { cwd });
  git("config", "commit.gpgsign", "false");
  fs.mkdirSync(path.join(cwd, "Formula"));
  fs.writeFileSync(path.join(cwd, "Formula/tui-test.rb"), "old formula\n");
  fs.writeFileSync(path.join(cwd, "unrelated.txt"), "unchanged\n");
  git("add", "Formula", "unrelated.txt");
  git("commit", "-q", "-s", "-m", "Initial formula fixture");
  git("init", "-q", "--bare", remote);
  git("remote", "add", "origin", remote);
  git("push", "-q", "origin", "main");
  fs.mkdirSync(mock);
  fs.writeFileSync(path.join(mock, "gh"), `#!${process.execPath}
const fs = require("node:fs");
fs.writeFileSync(process.env.TEST_GH_CALLS, JSON.stringify(process.argv.slice(2)));
if (process.env.TEST_GH_DENIED === "1") {
  console.error("GitHub Actions is not permitted to create or approve pull requests");
  process.exit(1);
}
console.log("https://github.com/microsoft/tui-test/pull/123");
`, { mode: 0o755 });
  return {
    cwd, remote, git, calls, summary,
    change() {
      fs.writeFileSync(path.join(cwd, "Formula/tui-test.rb"), "new formula\n");
      fs.writeFileSync(path.join(cwd, "unrelated.txt"), "unrelated local edit\n");
    },
    run(denied = false) {
      const result = spawnSync("bash", ["-c", script], {
        cwd, encoding: "utf8",
        env: {
          ...process.env, PATH: `${mock}${path.delimiter}${process.env.PATH}`,
          RELEASE_TAG: "0.1.2", GITHUB_RUN_ID: "42", GITHUB_RUN_ATTEMPT: "1",
          GITHUB_SERVER_URL: "https://github.com", GITHUB_REPOSITORY: "microsoft/tui-test",
          GITHUB_STEP_SUMMARY: summary, TEST_GH_CALLS: calls, TEST_GH_DENIED: denied ? "1" : "0",
        },
      });
      if (result.error) throw result.error;
      return result;
    },
  };
}

test("Homebrew update pushes only the formula and opens its PR", t => {
  const f = fixture(t);
  const original = f.git("rev-parse", "main");
  f.change();
  const result = f.run();
  assert.equal(result.status, 0, result.stdout + result.stderr);
  const branch = "homebrew-update/0.1.2-42-1";
  assert.equal(f.git("--git-dir", f.remote, "rev-parse", "main"), original);
  assert.equal(f.git("--git-dir", f.remote, "diff", "--name-only", "main", branch), "Formula/tui-test.rb");
  const args = JSON.parse(fs.readFileSync(f.calls, "utf8"));
  assert.deepEqual(args.slice(0, 2), ["pr", "create"]);
  assert.equal(args[args.indexOf("--head") + 1], branch);
  assert.equal(args[args.indexOf("--base") + 1], "main");
  assert.match(fs.readFileSync(f.summary, "utf8"), /https:\/\/github.com\/microsoft\/tui-test\/pull\/123/);
});

test("unchanged Homebrew formula needs no commit or PR", t => {
  const f = fixture(t);
  const result = f.run();
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assert.equal(fs.existsSync(f.calls), false);
  assert.equal(f.git("--git-dir", f.remote, "for-each-ref", "--format=%(refname)", "refs/heads"), "refs/heads/main");
});

test("Homebrew PR policy rejection fails the job explicitly", t => {
  const f = fixture(t);
  f.change();
  const result = f.run(true);
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /GitHub Actions is not permitted to create or approve pull requests/);
  assert.match(result.stdout + result.stderr, /Allow GitHub Actions to create and approve pull requests/);
});
