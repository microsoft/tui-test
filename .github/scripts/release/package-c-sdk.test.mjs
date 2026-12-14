import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { archiveBytes, readArchive, sha256 } from "./package-native.mjs";
import { bundleEntries, sdkEntries } from "./package-c-sdk.mjs";
import { createFixture, executableFixture, libraryFixture, root, targets } from "./release-fixtures.mjs";

function fixture(t) {
  const f = createFixture(t);
  for (const relative of ["bindings/c", "crates/tui-test-ffi/include",
    "crates/tui-test/assets/jetbrains-mono/OFL.txt", "crates/tui-test/assets/nerd-fonts/LICENSE",
    "crates/tui-test/assets/xtermjs/LICENSE", "crates/tui-test/assets/conpty/LICENSE"]) {
    fs.mkdirSync(path.dirname(path.join(f.root, relative)), { recursive: true });
    fs.cpSync(path.join(root, relative), path.join(f.root, relative), { recursive: true });
  }
  return f;
}

const importLibrary = Buffer.from("!<arch>\nimport library fixture");

test("SDK archives include matching headers, libraries, CMake, examples, and checksums for every target", async t => {
  const f = fixture(t);
  for (const target of Object.keys(targets)) {
    const windows = target.includes("windows");
    const entries = sdkEntries(f.root, target, libraryFixture(target), windows ? importLibrary : undefined);
    const manifest = JSON.parse(entries.get("manifest.json"));
    const header = entries.get("include/tui_test.h").toString("utf8");
    const abi = header.match(/^#define ABI_VERSION (\d+)$/m);
    assert.ok(abi, "the packaged header declares its ABI version");
    assert.equal(manifest.abiVersion, Number(abi[1]));
    assert.equal(manifest.target, target);
    assert.equal(manifest.revision, f.revision);
    assert.equal(entries.has("lib/tui_test_ffi.lib"), windows);
    assert.equal(entries.has("licenses/conpty.txt"), windows);
    for (const name of ["include/tui_test.h", "examples/basic.c", "examples/async.c",
      "examples/cpp.cpp", "lib/cmake/tui-test/tui-test-config.cmake"]) assert.ok(entries.has(name), name);
    for (const [name, hash] of Object.entries(manifest.files)) assert.equal(sha256(entries.get(name)), hash);
    const archive = archiveBytes(entries);
    assert.deepEqual(archiveBytes(entries), archive);
    assert.equal((await readArchive(archive)).length, entries.size);
  }
});

test("SDK packaging rejects wrong architectures and missing Windows import libraries", t => {
  const f = fixture(t);
  assert.throws(() => sdkEntries(f.root, "unknown", Buffer.alloc(0)), /Unknown SDK target/);
  assert.throws(() => sdkEntries(f.root, "x86_64-apple-darwin",
    libraryFixture("aarch64-apple-darwin")), /architecture/);
  assert.throws(() => sdkEntries(f.root, "x86_64-pc-windows-msvc",
    libraryFixture("x86_64-pc-windows-msvc")), /import library/);
});

test("combined archives preserve SDK files and make the CLI executable", async t => {
  const f = fixture(t);
  const target = "x86_64-unknown-linux-musl";
  const entries = sdkEntries(f.root, target, libraryFixture(target));
  const cli = executableFixture(target);
  const bundle = await bundleEntries(f.root, target, archiveBytes(entries), cli);
  for (const [name, data] of entries) {
    if (name !== "manifest.json") assert.deepEqual(bundle.entries.get(name), data);
  }
  const members = await readArchive(archiveBytes(bundle.entries, new Set([bundle.executable])));
  assert.equal(members.find(member => member.name === "bin/tui-test").mode, 0o755);
  assert.equal(JSON.parse(bundle.entries.get("manifest.json")).files["bin/tui-test"], sha256(cli));
});

test("bundle assembly requires the CLI platform and architecture to match the SDK", async t => {
  const f = fixture(t);
  for (const [target, wrongTarget] of [
    ["aarch64-unknown-linux-gnu", "x86_64-pc-windows-msvc"],
    ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"],
    ["aarch64-apple-darwin", "x86_64-apple-darwin"],
    ["aarch64-pc-windows-msvc", "x86_64-pc-windows-msvc"],
  ]) {
    const sdk = archiveBytes(sdkEntries(f.root, target, libraryFixture(target),
      target.includes("windows") ? importLibrary : undefined));
    for (const cli of [executableFixture(wrongTarget), Buffer.alloc(0),
      executableFixture(target).subarray(0, 10), Buffer.from("not an executable")]) {
      await assert.rejects(bundleEntries(f.root, target, sdk, cli), /Executable format or architecture/);
    }
  }
});

test("bundle assembly accepts matching executables on every target, including Linux PIE", async t => {
  const f = fixture(t);
  for (const target of Object.keys(targets)) {
    const sdk = archiveBytes(sdkEntries(f.root, target, libraryFixture(target),
      target.includes("windows") ? importLibrary : undefined));
    const cli = executableFixture(target);
    const bundle = await bundleEntries(f.root, target, sdk, cli);
    assert.deepEqual(bundle.entries.get(bundle.executable), cli);
    if (target.includes("linux")) {
      cli.writeUInt16LE(3, 16);
      await bundleEntries(f.root, target, sdk, cli);
    }
    await assert.rejects(bundleEntries(f.root, target, sdk, libraryFixture(target)),
      /Executable format or architecture/);
  }
});

test("Linux bundles accept real PIE executables but reject shared libraries", {
  skip: process.platform !== "linux",
}, async t => {
  const f = fixture(t);
  const target = { x64: "x86_64", arm64: "aarch64" }[process.arch] + "-unknown-linux-gnu";
  const binaries = [];
  for (const [name, flags] of [
    ["library.so", ["-shared", "-fPIC"]],
    ["cli", ["-fPIE", "-pie"]],
    ["static-cli", ["-static-pie"]],
  ]) {
    const output = path.join(f.root, name);
    execFileSync("cc", ["-x", "c", "-", ...flags, "-o", output], {
      input: "int main(void) { return 0; }\n",
    });
    const data = fs.readFileSync(output);
    assert.equal(data.readUInt16LE(16), 3, `${name} must exercise ET_DYN validation`);
    binaries.push(data);
  }
  const [library, ...executables] = binaries;
  const sdk = archiveBytes(sdkEntries(f.root, target, library));
  await assert.rejects(bundleEntries(f.root, target, sdk, library), /Executable format or architecture/);
  for (const cli of executables) {
    const bundle = await bundleEntries(f.root, target, sdk, cli);
    assert.deepEqual(bundle.entries.get(bundle.executable), cli);
  }
});

test("bundle assembly rejects corrupt SDK content and mismatched releases", async t => {
  const f = fixture(t);
  const target = "x86_64-unknown-linux-gnu";
  const entries = sdkEntries(f.root, target, libraryFixture(target));
  const cli = executableFixture(target);
  const altered = new Map(entries);
  altered.set("include/tui_test.h", Buffer.from("wrong header"));
  await assert.rejects(bundleEntries(f.root, target, archiveBytes(altered), cli), /checksum mismatch/);
  await assert.rejects(bundleEntries(f.root, "aarch64-unknown-linux-gnu", archiveBytes(entries), cli), /mismatch/);
  altered.set("../escape", Buffer.from("unsafe"));
  await assert.rejects(bundleEntries(f.root, target, archiveBytes(altered), cli), /Unexpected SDK archive member/);
});
