import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { GO_VERSION_FILES } from "./verify-go-version.mjs";

export function nightlyVersions(base, runNumber) {
  const match = /^(\d+\.\d+)\.(\d+)(-beta\.\d+)?$/.exec(base);
  if (!match || !/^[1-9]\d*$/.test(runNumber)) throw new Error("Invalid nightly base version or run number");
  // Target the upcoming release so a nightly sorts after the last stable version.
  const next = `${match[1]}.${BigInt(match[2]) + (match[3] ? 0n : 1n)}`;
  return { version: `${next}-nightly.${runNumber}`, python: `${next}.dev${runNumber}` };
}

export function prepareNightly(root, runNumber) {
  const read = name => fs.readFileSync(path.join(root, name), "utf8");
  const write = (name, value) => fs.writeFileSync(path.join(root, name), value);
  const pkg = JSON.parse(read("bindings/js/package.json"));
  const base = pkg.version;
  const { version, python } = nightlyVersions(base, runNumber);
  const replace = (name, from, to) => {
    const text = read(name);
    if (!text.includes(from)) throw new Error(`Missing ${from} in ${name}`);
    write(name, text.replaceAll(from, to));
  };
  const lock = JSON.parse(read("bindings/js/package-lock.json"));
  pkg.version = lock.version = lock.packages[""].version = version;
  write("bindings/js/package.json", `${JSON.stringify(pkg, null, 2)}\n`);
  write("bindings/js/package-lock.json", `${JSON.stringify(lock, null, 2)}\n`);
  replace("Cargo.toml", `[workspace.package]\nversion = "${base}"`, `[workspace.package]\nversion = "${version}"`);
  replace("bindings/js/src/version.ts", `VERSION = "${base}"`, `VERSION = "${version}"`);
  replace("bindings/python/pyproject.toml", `version = "${base}"`, `version = "${python}"`);
  replace("bindings/python/src/tui_test/_config.py", `VERSION = "${base}"`, `VERSION = "${python}"`);
  for (const name of GO_VERSION_FILES) {
    if (!fs.existsSync(path.join(root, name)) && name.startsWith("docs/website/")) continue;
    const command = "go get github.com/microsoft/tui-test/bindings/go@v";
    replace(name, command + base, command + version);
  }
  return version;
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  console.log(prepareNightly(process.cwd(), process.argv[2]));
}
