#!/usr/bin/env node
// Short commands to run and build One Drop on every platform.
//
//   npm run dev                  desktop app, reloads when the UI changes
//   npm run dev android          on a running Android emulator or a phone over USB
//   npm run dev ios              on the iOS Simulator (add a name: npm run dev ios "iPhone 17")
//
//   npm run build                desktop app for this computer (.dmg, .msi, .exe, .AppImage, .deb, .rpm)
//   npm run build mac universal  macOS app for both Apple silicon and Intel Macs
//   npm run build apk            Android APK for arm64 phones (almost every phone today)
//   npm run build apk universal  one APK for every CPU type: arm64, armv7, x86_64
//   npm run build apk split      one APK per CPU type
//   npm run build aab            Android App Bundle for Google Play
//   npm run build ipa            iPhone app (.ipa), signed with your Apple Development certificate
//   npm run build ipa unsigned   unsigned .ipa, for tools that sign it with your own Apple ID
//   npm run build ios-sim        app for the iOS Simulator
//
// Builds are release builds unless you add "debug". Words can also be written as
// flags: npm run build -- apk --split --release. Other flags go to the Tauri CLI.
// Finished files are copied to dist/ at the repository root. Set ONEDROP_VERSION
// to build a version other than the one in tauri.conf.json (the release workflow
// sets it from the git tag).

import { execFileSync, spawnSync } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync } from 'node:fs';
import { createRequire } from 'node:module';
import { homedir, platform } from 'node:os';
import { basename, dirname, join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..');
const CLIENT = join(ROOT, 'apps/client');
const TAURI = join(CLIENT, 'src-tauri');
const ANDROID = join(TAURI, 'gen/android');
const APPLE = join(TAURI, 'gen/apple');
const DIST = join(ROOT, 'dist');
const CONFIG = JSON.parse(readFileSync(join(TAURI, 'tauri.conf.json'), 'utf8'));
const VERSION_OVERRIDE = process.env.ONEDROP_VERSION?.trim().replace(/^v/, '');
const VERSION = VERSION_OVERRIDE || CONFIG.version;

const TARGETS = {
  dev: ['desktop', 'android', 'ios'],
  build: ['desktop', 'mac', 'macos', 'windows', 'linux', 'apk', 'aab', 'ipa', 'ios-sim'],
};
const OPTIONS = {
  release: 'release',
  debug: 'debug',
  split: 'split',
  splits: 'split',
  universal: 'universal',
  unsigned: 'unsigned',
};
const PHONE_ABIS = ['aarch64', 'armv7', 'x86_64'];
const FLAVOR_NAMES = { arm64: 'arm64', arm: 'armv7', x86: 'x86', x86_64: 'x86_64' };
const HOST = { darwin: 'mac', win32: 'windows', linux: 'linux' }[platform()];

// The usage text is the comment at the top of this file.
const header = readFileSync(fileURLToPath(import.meta.url), 'utf8').split('\n').slice(1);
const USAGE = header
  .slice(0, header.findIndex((line) => !line.startsWith('//')))
  .map((line) => line.replace(/^\/\/ ?/, ''))
  .join('\n');

function fail(message) {
  console.error(`\n${message}\n`);
  process.exit(1);
}

// ---------------------------------------------------------------------------
// Arguments

const [mode, ...args] = process.argv.slice(2);
if (!TARGETS[mode]) fail(USAGE);

let target;
const options = new Set();
const passthrough = [];

for (let i = 0; i < args.length; i++) {
  const arg = args[i];
  const word = arg.replace(/^--?/, '').toLowerCase();
  if (word === 'help' || word === 'h') {
    console.log(USAGE);
    process.exit(0);
  } else if (!target && TARGETS[mode].includes(word)) {
    target = word;
  } else if (OPTIONS[word]) {
    options.add(OPTIONS[word]);
  } else if (!arg.startsWith('-') && !(mode === 'dev' && ['android', 'ios'].includes(target))) {
    // Only a phone or simulator name may follow `dev android` / `dev ios`.
    fail(`Unknown word "${arg}".\n\n${USAGE}`);
  } else {
    passthrough.push(arg);
    // Keep a flag's value with it, for example --export-method app-store-connect.
    const next = args[i + 1];
    if (arg.startsWith('-') && next && !next.startsWith('-') && !OPTIONS[next] && !TARGETS[mode].includes(next)) {
      passthrough.push(next);
      i++;
    }
  }
}

// `npm run build apk --split` (without `--`) hands the flags to npm, which
// passes them on as npm_config_* variables.
for (const [name, option] of Object.entries(OPTIONS)) {
  if (process.env[`npm_config_${name}`] === 'true') options.add(option);
}

target ??= 'desktop';
if (target === 'macos') target = 'mac';
const desktop = ['desktop', 'mac', 'windows', 'linux'].includes(target);

if (options.has('release') && options.has('debug')) fail('Choose either release or debug, not both.');
if (options.has('split') && !['apk', 'aab'].includes(target)) fail('"split" only works with apk and aab.');
if (options.has('split') && options.has('universal')) fail('Choose either split or universal, not both.');
if (options.has('universal') && !(target === 'apk' || (desktop && HOST === 'mac'))) fail('"universal" only works with apk, and with mac on a Mac.');
if (options.has('unsigned') && target !== 'ipa') fail('"unsigned" only works with ipa.');
if (desktop && target !== 'desktop' && target !== HOST) fail(`Build the ${target} app on a ${target} computer. This one runs ${HOST}.`);

// ---------------------------------------------------------------------------
// Environment

function androidEnv(env) {
  const home = homedir();
  const sdk =
    env.ANDROID_HOME ||
    env.ANDROID_SDK_ROOT ||
    [join(home, 'Library/Android/sdk'), join(home, 'Android/Sdk'), env.LOCALAPPDATA && join(env.LOCALAPPDATA, 'Android/Sdk')].find(
      (dir) => dir && existsSync(dir),
    );
  if (!sdk) fail('Android SDK not found. Install Android Studio, or set ANDROID_HOME.');

  let ndk = env.NDK_HOME;
  if (!ndk) {
    const dir = join(sdk, 'ndk');
    const versions = existsSync(dir)
      ? readdirSync(dir)
          .filter((name) => /^\d/.test(name))
          .sort((a, b) => a.localeCompare(b, undefined, { numeric: true }))
      : [];
    if (!versions.length) fail('Android NDK not found. Install it in Android Studio (SDK Manager > SDK Tools > NDK), or set NDK_HOME.');
    ndk = join(dir, versions.at(-1));
  }

  let java = env.JAVA_HOME;
  if (!java && platform() === 'darwin') {
    for (const version of ['21', '17']) {
      try {
        java = execFileSync('/usr/libexec/java_home', ['-v', version], { stdio: ['ignore', 'pipe', 'ignore'] })
          .toString()
          .trim();
        break;
      } catch {}
    }
    const studio = '/Applications/Android Studio.app/Contents/jbr/Contents/Home';
    if (!java && existsSync(studio)) java = studio;
  }

  return { ...env, ANDROID_HOME: sdk, NDK_HOME: ndk, ...(java && { JAVA_HOME: java }) };
}

// Tauri signs iPhone builds with the team in APPLE_DEVELOPMENT_TEAM. When it is
// not set, read the team from the Apple Development certificate in the keychain.
function appleTeam() {
  if (process.env.APPLE_DEVELOPMENT_TEAM) return process.env.APPLE_DEVELOPMENT_TEAM;
  try {
    const pem = execFileSync('security', ['find-certificate', '-c', 'Apple Development', '-p'], { stdio: ['ignore', 'pipe', 'ignore'] });
    const subject = execFileSync('openssl', ['x509', '-noout', '-subject'], { input: pem }).toString();
    return subject.match(/OU\s*=\s*([A-Z0-9]{10})\b/)?.[1];
  } catch {
    return undefined;
  }
}

function baseEnv() {
  const cargoBin = join(homedir(), '.cargo/bin');
  const sep = platform() === 'win32' ? ';' : ':';
  const path = process.env.PATH ?? '';
  return existsSync(cargoBin) && !path.split(sep).includes(cargoBin) ? { ...process.env, PATH: `${path}${sep}${cargoBin}` } : { ...process.env };
}

// ---------------------------------------------------------------------------
// Tauri CLI

function tauri(cliArgs, env) {
  let bin;
  try {
    const require = createRequire(join(CLIENT, 'package.json'));
    const pkgPath = require.resolve('@tauri-apps/cli/package.json');
    const pkg = JSON.parse(readFileSync(pkgPath, 'utf8'));
    bin = join(dirname(pkgPath), typeof pkg.bin === 'string' ? pkg.bin : pkg.bin.tauri);
  } catch {
    fail('The Tauri CLI is not installed. Run npm install first.');
  }
  console.log(`\n> tauri ${cliArgs.join(' ')}\n`);
  const result = spawnSync(process.execPath, [bin, ...cliArgs], { cwd: CLIENT, env, stdio: 'inherit' });
  if (result.status !== 0) process.exit(result.status ?? 1);
}

function flagValue(...names) {
  const index = passthrough.findIndex((arg) => names.includes(arg));
  return index >= 0 ? passthrough[index + 1] : undefined;
}

// ---------------------------------------------------------------------------
// Commands

const debug = options.has('debug');
const env = baseEnv();
const started = Date.now();

if (mode === 'dev') {
  const release = options.has('release') ? ['--release'] : [];
  if (target === 'desktop') tauri(['dev', ...release, ...passthrough], env);
  if (target === 'android') tauri(['android', 'dev', ...release, ...passthrough], androidEnv(env));
  if (target === 'ios') {
    const team = appleTeam();
    tauri(['ios', 'dev', ...release, ...passthrough], team ? { ...env, APPLE_DEVELOPMENT_TEAM: team } : env);
  }
  process.exit(0);
}

// Settings that override tauri.conf.json for this build only.
const configArgs = (extra = {}) => {
  const config = { ...(VERSION_OVERRIDE ? { version: VERSION } : {}), ...extra };
  return Object.keys(config).length ? ['--config', JSON.stringify(config)] : [];
};
const common = [...(debug ? ['--debug'] : []), ...configArgs()];
const suffix = debug ? '-debug' : '';
let outputs = [];

switch (target) {
  case 'desktop':
  case 'mac':
  case 'windows':
  case 'linux': {
    let rustTarget = flagValue('--target', '-t');
    const targetArgs = [];
    if (!rustTarget && options.has('universal')) {
      rustTarget = 'universal-apple-darwin';
      targetArgs.push('--target', rustTarget);
      spawnSync('rustup', ['target', 'add', 'aarch64-apple-darwin', 'x86_64-apple-darwin'], { cwd: ROOT, env, stdio: 'inherit' });
    }
    // With the update signing key, also build the signed packages the
    // in-app updater downloads (.app.tar.gz on macOS) and their .sig files.
    const updates = Boolean(env.TAURI_SIGNING_PRIVATE_KEY);
    const desktopCommon = [
      ...(debug ? ['--debug'] : []),
      ...configArgs(updates ? { bundle: { createUpdaterArtifacts: true } } : {}),
    ];
    tauri(['build', ...desktopCommon, ...targetArgs, ...passthrough], env);
    const bundle = join(ROOT, 'target', ...(rustTarget ? [rustTarget] : []), debug ? 'debug' : 'release', 'bundle');
    const cpu = rustTarget?.startsWith('universal') ? 'universal' : undefined;
    // Only packages and their signatures: the .deb bundler leaves its own
    // control.tar.gz and data.tar.gz behind, which must not be published.
    const packages = /\.(dmg|msi|exe|AppImage|deb|rpm|app\.tar\.gz)(\.sig)?$/;
    outputs = findNew(bundle, packages).map((file) => [file, desktopName(file, cpu)]);
    break;
  }

  case 'apk':
  case 'aab': {
    const split = options.has('split');
    const userTargets = flagValue('--target', '-t') !== undefined;
    const abis = target === 'apk' && !split && !options.has('universal') ? ['aarch64'] : PHONE_ABIS;
    const targetArgs = userTargets ? [] : ['--target', ...abis];
    tauri(['android', 'build', `--${target}`, ...(split ? ['--split-per-abi'] : []), ...common, ...targetArgs, ...passthrough], androidEnv(env));

    const kind = target === 'apk' ? 'apk' : 'bundle';
    outputs = findNew(join(ANDROID, 'app/build/outputs', kind), new RegExp(`\\.${target}$`)).map((file) => {
      const flavor = basename(file).match(/^app-([a-z0-9_]+)-/)?.[1] ?? 'universal';
      let abi = FLAVOR_NAMES[flavor] ?? flavor;
      if (flavor === 'universal') abi = target === 'aab' ? '' : abis.length === 1 && !userTargets ? 'arm64' : 'universal';
      return [file, `OneDrop-${VERSION}${abi ? `-${abi}` : ''}${suffix}.${target}`];
    });
    if (!debug && !existsSync(join(ANDROID, 'keystore.properties'))) {
      console.log('\nNote: signed with the Android debug key, which is fine for installing on your own phones.');
      console.log('For Google Play, add your own key in apps/client/src-tauri/gen/android/keystore.properties (see README).');
    }
    break;
  }

  case 'ipa': {
    const unsigned = options.has('unsigned');
    let ipaEnv = env;
    if (!unsigned) {
      const team = appleTeam();
      if (!team)
        fail(
          'No Apple Development certificate found. Sign in to your Apple account in Xcode > Settings > Accounts,\n' +
            'set APPLE_DEVELOPMENT_TEAM, or build an unsigned .ipa with: npm run build ipa unsigned',
        );
      ipaEnv = { ...env, APPLE_DEVELOPMENT_TEAM: team };
    }
    const exportMethod = unsigned || flagValue('--export-method') ? [] : ['--export-method', 'debugging'];
    tauri(['ios', 'build', ...common, ...(unsigned ? ['--no-sign'] : []), ...exportMethod, ...passthrough], ipaEnv);
    outputs = findNew(join(APPLE, 'build'), /\.ipa$/).map((file) => [file, `OneDrop-${VERSION}${unsigned ? '-unsigned' : ''}${suffix}.ipa`]);
    break;
  }

  case 'ios-sim': {
    tauri(['ios', 'build', '--target', 'aarch64-sim', ...common, ...passthrough], env);
    // Xcode updates the .app in place, so its date does not show a new build.
    const app = join(APPLE, 'build/arm64-sim', `${CONFIG.productName}.app`);
    outputs = existsSync(app) ? [[app, `OneDrop-${VERSION}-simulator${suffix}.app`]] : [];
    break;
  }
}

// ---------------------------------------------------------------------------
// Copy the finished files to dist/

if (!outputs.length) fail('The build finished, but no new files were found to copy to dist/.');
mkdirSync(DIST, { recursive: true });
console.log('\nDone:');
for (const [from, name] of outputs) {
  const to = join(DIST, name);
  rmSync(to, { recursive: true, force: true });
  cpSync(from, to, { recursive: true });
  console.log(`  ${relative(process.cwd(), to)}  (${formatSize(sizeOf(to))})`);
}
console.log('');

// OneDrop-<version>-<os>-<cpu>.<ext>, from Tauri names such as "One Drop_0.1.0_x64_en-US.msi".
// `cpu` names the architecture when the file name does not (One Drop.app.tar.gz).
function desktopName(file, cpu) {
  const name = basename(file);
  const token = name.match(/universal|aarch64|arm64|x86_64|amd64|x64|i686|i386|x86/)?.[0];
  const arch = { aarch64: 'arm64', x86_64: 'x64', amd64: 'x64', i686: 'x86', i386: 'x86' }[token] ?? token ?? cpu ?? process.arch;
  const os = { mac: 'macos', windows: 'windows', linux: 'linux' }[HOST];
  const ext = name.match(/(-setup\.exe|\.app\.tar\.gz|\.[A-Za-z]+)(\.sig)?$/)?.[0] ?? '';
  return `OneDrop-${VERSION}-${os}-${arch}${suffix}${ext}`;
}

// Files under `dir` whose names match `pattern` and that this build wrote.
function findNew(dir, pattern) {
  if (!existsSync(dir)) return [];
  const found = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) found.push(...findNew(path, pattern));
    else if (pattern.test(entry.name) && statSync(path).mtimeMs >= started - 2000) found.push(path);
  }
  return found;
}

function sizeOf(path) {
  const stat = statSync(path);
  if (!stat.isDirectory()) return stat.size;
  return readdirSync(path).reduce((total, name) => total + sizeOf(join(path, name)), 0);
}

function formatSize(bytes) {
  return bytes >= 1 << 20 ? `${(bytes / (1 << 20)).toFixed(1)} MB` : `${Math.ceil(bytes / 1024)} KB`;
}
