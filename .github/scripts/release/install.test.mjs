import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { zipSync } from "fflate";
import { archiveBytes } from "./package-native.mjs";
import { createFixture, root } from "./release-fixtures.mjs";

for (const windows of [false, true]) {
  test(`${windows ? "PowerShell" : "POSIX"} installer accepts release notices and legacy archives only`, {
    skip: !windows && process.platform === "win32",
  }, async t => {
    const fixture = createFixture(t);
    const binary = windows ? "tui-test.exe" : "tui-test";
    const contents = Buffer.from("installer binary fixture\n");
    const archive = path.join(fixture.root, windows ? "release.zip" : "release.tar.gz");
    const installDir = path.join(fixture.root, "installed");
    const mocks = path.join(fixture.root, "mocks");
    fs.mkdirSync(mocks);
    fs.writeFileSync(path.join(mocks, "curl"), `#!/bin/sh
while [ "$#" -gt 0 ]; do
  if [ "$1" = "-o" ]; then cp "$INSTALL_TEST_ARCHIVE" "$2"; exit; fi
  shift
done
exit 1
`, { mode: 0o755 });
    const wrapper = path.join(fixture.root, "install-test.ps1");
    fs.writeFileSync(wrapper, `
$ErrorActionPreference = "Stop"
$env:OS = "Windows_NT"
$env:PROCESSOR_ARCHITEW6432 = "AMD64"
function Invoke-WebRequest {
    param($Uri, $OutFile, $UseBasicParsing, $Headers)
    Copy-Item -LiteralPath $env:INSTALL_TEST_ARCHIVE -Destination $OutFile
}
${process.platform === "win32" ? "" : "function Unblock-File { param($LiteralPath) }"}
function Write-Host {
    param($Object)
    [Console]::WriteLine($Object)
    # Stop after installation so the test cannot change the user's PATH.
    if ($Object -like "Installed tui-test to *") { throw "INSTALL_TEST_COMPLETE" }
}
try {
    & $env:INSTALL_TEST_SCRIPT
    throw "Installer did not install the binary"
} catch {
    if ($_.Exception.Message -eq "INSTALL_TEST_COMPLETE") { exit 0 }
    [Console]::Error.WriteLine($_)
    exit 1
}
`);
    const noticeEntries = [
      ["LICENSE", Buffer.from("project license")],
      ["licenses/xtermjs.txt", Buffer.from("vendored notices")],
    ];
    const binaryPath = path.join(fixture.root, binary);
    fs.writeFileSync(binaryPath, contents);
    const target = windows ? "x86_64-pc-windows-msvc" : "aarch64-apple-darwin";
    fixture.run("cli", ["--binary", binaryPath, "--target", target, "--output", fixture.root]);
    const release = fs.readFileSync(path.join(fixture.root, `tui-test-${target}.${windows ? "zip" : "tar.gz"}`));
    const cases = [
      { name: "current release", data: release, succeeds: true },
      { name: "legacy release", entries: [[binary, contents]], succeeds: true },
      { name: "binary after notices", entries: [...noticeEntries, [binary, contents]], succeeds: true },
      { name: "unexpected file", entries: [[binary, contents], ["extra.txt", contents]] },
      { name: "nested binary", entries: [[`nested/${binary}`, contents]] },
      { name: "wrong notice path", entries: [[binary, contents], ["xtermjs.txt", contents]] },
      { name: "missing binary", entries: noticeEntries },
      { name: "parent traversal", entries: [[binary, contents], ["../outside", contents]] },
    ];
    if (!windows) cases.push(
      { name: "legacy dot prefix", entries: [[`./${binary}`, contents]], succeeds: true },
      { name: "duplicate binary", entries: [[binary, contents], [`./${binary}`, contents]] },
    );
    for (const { name, data, entries, succeeds = false } of cases) {
      await t.test(name, () => {
        fs.rmSync(installDir, { recursive: true, force: true });
        fs.writeFileSync(archive, data ?? (windows
          ? zipSync(Object.fromEntries(entries))
          : archiveBytes(new Map(entries))));
        const result = spawnSync(windows ? "pwsh" : "sh", windows
          ? ["-NoLogo", "-NoProfile", "-File", wrapper]
          : [path.join(root, "install/install.sh")], {
          encoding: "utf8",
          env: {
            ...process.env,
            PATH: `${mocks}${path.delimiter}${process.env.PATH}`,
            TUI_TEST_VERSION: "1.2.3",
            TUI_TEST_INSTALL_DIR: installDir,
            TUI_TEST_NO_MODIFY_PATH: "1",
            INSTALL_TEST_ARCHIVE: archive,
            INSTALL_TEST_SCRIPT: path.join(root, "install/install.ps1"),
          },
        });
        if (result.error) throw result.error;
        if (succeeds) {
          assert.equal(result.status, 0, result.stdout + result.stderr);
          assert.deepEqual(fs.readFileSync(path.join(installDir, binary)), contents);
        } else {
          assert.notEqual(result.status, 0, result.stdout);
          assert.match(result.stderr, /Downloaded archive has unexpected contents/);
          assert.equal(fs.existsSync(path.join(installDir, binary)), false);
        }
      });
    }
  });
}
