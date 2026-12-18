#!/usr/bin/env node
// Writes dist/latest.json, the file the desktop app's updater reads, from the
// signed update packages in dist/. The release workflow runs it before it
// publishes a tag:
//
//   node scripts/latest-json.mjs <dist folder> <tag> <owner/repo>
//
// Packages without a .sig file next to them are left out. With none at all
// (no TAURI_SIGNING_PRIVATE_KEY secret), no latest.json is written.

import { existsSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const [dist, tag, repo] = process.argv.slice(2);
if (!dist || !tag || !repo) {
  console.error('Usage: node scripts/latest-json.mjs <dist folder> <tag> <owner/repo>');
  process.exit(1);
}
const version = tag.replace(/^v/, '');
const files = existsSync(dist) ? readdirSync(dist) : [];

// The package for each updater platform key. The app looks for
// "<os>-<arch>-<installer>" first, then "<os>-<arch>". Linux has no plain key:
// each kind of install gets its own kind of package.
const wanted = [
  { keys: ['darwin-aarch64', 'darwin-aarch64-app'], match: /-macos-(universal|arm64)\.app\.tar\.gz$/ },
  { keys: ['darwin-x86_64', 'darwin-x86_64-app'], match: /-macos-(universal|x64)\.app\.tar\.gz$/ },
  { keys: ['windows-x86_64', 'windows-x86_64-nsis'], match: /-windows-x64-setup\.exe$/ },
  { keys: ['windows-x86_64-msi'], match: /-windows-x64\.msi$/ },
  { keys: ['linux-x86_64-appimage'], match: /-linux-x64\.AppImage$/ },
  // Installed packages update through the system's own installer (it asks
  // for the admin password).
  { keys: ['linux-x86_64-deb'], match: /-linux-x64\.deb$/ },
  { keys: ['linux-x86_64-rpm'], match: /-linux-x64\.rpm$/ },
];

const platforms = {};
for (const { keys, match } of wanted) {
  const file = files.find((name) => match.test(name) && name.includes(`-${version}-`));
  if (!file || !files.includes(`${file}.sig`)) continue;
  const entry = {
    signature: readFileSync(join(dist, `${file}.sig`), 'utf8').trim(),
    url: `https://github.com/${repo}/releases/download/${encodeURIComponent(tag)}/${encodeURIComponent(file)}`,
  };
  for (const key of keys) platforms[key] = entry;
}

if (!Object.keys(platforms).length) {
  console.log('No signed update packages in dist/, so no latest.json.');
  process.exit(0);
}

const manifest = {
  version,
  notes: `https://github.com/${repo}/releases/tag/${tag}`,
  pub_date: new Date().toISOString(),
  platforms,
};
writeFileSync(join(dist, 'latest.json'), `${JSON.stringify(manifest, null, 2)}\n`);
console.log(`Wrote latest.json for ${Object.keys(platforms).join(', ')}`);
