function runNumber(version) {
  const match = /^\d+\.\d+\.\d+-nightly\.([1-9]\d*)$/.exec(version);
  if (!match) throw new Error(`Unexpected npm nightly version: ${version}`);
  return BigInt(match[1]);
}

const [version, ...packages] = process.argv.slice(2);
const candidate = runNumber(version);
// Check every dist-tag before publishing anything: a newer run may have
// published a platform package but not yet reached the root package.
for (const name of packages) {
  const url = new URL(`/-/package/@microsoft%2f${name}/dist-tags`, process.env.NPM_CONFIG_REGISTRY);
  const response = await fetch(url);
  if (response.status === 404) continue;
  if (!response.ok) throw new Error(`Cannot check @microsoft/${name} dist-tags: HTTP ${response.status}`);
  const { nightly } = await response.json();
  if (nightly !== undefined && runNumber(nightly) > candidate) {
    throw new Error(`@microsoft/${name}@nightly is already ${nightly}; refusing to publish ${version}`);
  }
}
