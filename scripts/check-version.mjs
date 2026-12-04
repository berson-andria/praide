import { readFileSync } from 'node:fs';

const packageJson = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8'));
const tauriConfig = JSON.parse(
  readFileSync(new URL('../src-tauri/tauri.conf.json', import.meta.url), 'utf8'),
);
const cargoToml = readFileSync(new URL('../src-tauri/Cargo.toml', import.meta.url), 'utf8');
const cargoVersion = cargoToml.match(/^version\s*=\s*"([^"]+)"/m)?.[1];
const versions = {
  package: packageJson.version,
  cargo: cargoVersion,
  tauri: tauriConfig.version,
};

if (Object.values(versions).some((version) => !version)) {
  console.error('Could not read all app versions:', versions);
  process.exitCode = 1;
} else if (new Set(Object.values(versions)).size !== 1) {
  console.error('App versions differ:', versions);
  process.exitCode = 1;
} else {
  const [version] = Object.values(versions);
  const tag = process.argv[2];
  if (tag && tag !== `v${version}`) {
    console.error(`Tag "${tag}" must be "v${version}".`);
    process.exitCode = 1;
  } else {
    console.log(`All app versions match: ${version}${tag ? ` (${tag})` : ''}`);
  }
}
