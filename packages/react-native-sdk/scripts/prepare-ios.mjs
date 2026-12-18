#!/usr/bin/env node
// Places the iOS content react-native-sdk.podspec vendors under ios/vendor/
// (git-ignored, packed into the npm package):
//
// - SwiftDashSDK/: a copy of packages/swift-sdk/Sources/SwiftDashSDK.
// - DashSDKFFI.xcframework: downloaded from the Platform GitHub release of
//   this package's version, or with `--local` taken from a local build at
//   packages/swift-sdk/DashSDKFFI.xcframework.
//
// A download is refused unless its SHA-256 equals the release's published
// checksum (DashSDKFFI-<version>.checksum.txt, written by
// `swift package compute-checksum` in .github/workflows/release-swift-sdk.yml),
// and unless the Swift sources being copied are the ones the release's
// xcframework was built with (DashSDKFFI-<version>.commit.txt): the two must
// come from the same revision, or the Swift code calls a C interface the
// library does not have.
//
// `prepack` runs it without flags, so a published package always holds the
// release's verified framework: a local build is unchecked and may be a stale
// or a debug one, and is used only when asked for, for development:
// `npm run prepare:ios -- --local`. Node built-ins only.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const RELEASE_DOWNLOAD_BASE = 'https://github.com/dashpay/platform/releases/download';

/** The asset names release-swift-sdk.yml attaches to the release of `version`. */
export function releaseAssetNames(version) {
  return {
    zip: `DashSDKFFI-${version}.xcframework.zip`,
    checksum: `DashSDKFFI-${version}.checksum.txt`,
    commit: `DashSDKFFI-${version}.commit.txt`,
  };
}

/** The download URL of one asset of the release tagged `v<version>`. */
export function releaseAssetUrl(version, name) {
  return `${RELEASE_DOWNLOAD_BASE}/v${version}/${name}`;
}

export function sha256Hex(bytes) {
  return createHash('sha256').update(bytes).digest('hex');
}

/**
 * Returns the digest when the SHA-256 of `zipBytes` equals the checksum file's
 * content, and throws otherwise.
 */
export function verifyChecksum(zipBytes, checksumText) {
  const expected = checksumText.trim().toLowerCase();
  if (!/^[0-9a-f]{64}$/.test(expected)) {
    throw new Error(`the published checksum is not a SHA-256 digest: "${checksumText.trim()}"`);
  }
  const actual = sha256Hex(zipBytes);
  if (actual !== expected) {
    throw new Error(
      `checksum mismatch for the downloaded xcframework: the release publishes ${expected}, `
      + `the download hashes to ${actual}. Refusing to use it.`,
    );
  }
  return actual;
}

/** Returns the 40-character commit the release's xcframework was built from, or throws. */
export function parseBuiltCommit(commitText) {
  const commit = commitText.trim().toLowerCase();
  if (!/^[0-9a-f]{40}$/.test(commit)) {
    throw new Error(`the release's build commit record is not a commit hash: "${commitText.trim()}"`);
  }
  return commit;
}

/** How long one release asset may take to download before the attempt is given up. */
const DOWNLOAD_TIMEOUT_MS = 10 * 60 * 1000;

async function download(url) {
  const response = await fetch(url, { signal: AbortSignal.timeout(DOWNLOAD_TIMEOUT_MS) });
  if (!response.ok) {
    throw new Error(`download failed: ${url} answered ${response.status} ${response.statusText}`);
  }
  return Buffer.from(await response.arrayBuffer());
}

/**
 * Throws unless the folder at `sourcesPath` holds exactly the files `commit`
 * has there. The whole folder is copied into the package and compiled, so a
 * changed tracked file and a file git does not track (ignored or not) are
 * both refused.
 */
export function requireSourcesBuiltAt(repoRoot, commit, sourcesPath) {
  try {
    execFileSync('git', ['-C', repoRoot, 'diff', '--quiet', commit, '--', sourcesPath], { stdio: 'ignore' });
  } catch (error) {
    if (error.status === 1) {
      throw new Error(
        `${sourcesPath} differs from the revision the release's xcframework was built from (${commit}). `
        + 'Pack from that revision, or build DashSDKFFI.xcframework locally with packages/swift-sdk/build_ios.sh.',
      );
    }
    throw new Error(
      `could not compare ${sourcesPath} with ${commit} (git exited with ${error.status}). `
      + 'Fetch the release tag so the commit is present, or build DashSDKFFI.xcframework locally.',
    );
  }
  // `git diff` compares tracked files only. Without --exclude-standard,
  // `ls-files --others` lists every file git does not track, ignored ones too.
  const untracked = execFileSync(
    'git',
    ['-C', repoRoot, 'ls-files', '--others', '-z', '--', sourcesPath],
    { encoding: 'utf8' },
  ).split('\0').filter((name) => name !== '');
  if (untracked.length > 0) {
    throw new Error(
      `${sourcesPath} holds files that are not in the revision the release's xcframework was built from `
      + `(${commit}): ${untracked.join(', ')}. Remove them, or build DashSDKFFI.xcframework locally.`,
    );
  }
}

function extract(zipPath, destination) {
  if (process.platform === 'darwin') {
    execFileSync('ditto', ['-x', '-k', zipPath, destination], { stdio: 'inherit' });
  } else {
    execFileSync('unzip', ['-q', zipPath, '-d', destination], { stdio: 'inherit' });
  }
}

/** Downloads, verifies and extracts the release xcframework; returns its path in a temporary folder. */
async function xcframeworkFromRelease(version, repoRoot, sourcesPath) {
  const names = releaseAssetNames(version);
  const [zip, checksum, commitRecord] = await Promise.all([
    download(releaseAssetUrl(version, names.zip)),
    download(releaseAssetUrl(version, names.checksum)),
    download(releaseAssetUrl(version, names.commit)),
  ]);
  const digest = verifyChecksum(zip, checksum.toString('utf8'));
  const commit = parseBuiltCommit(commitRecord.toString('utf8'));
  requireSourcesBuiltAt(repoRoot, commit, sourcesPath);

  const work = mkdtempSync(path.join(tmpdir(), 'dash-rn-sdk-xcframework-'));
  let framework;
  try {
    const zipPath = path.join(work, names.zip);
    writeFileSync(zipPath, zip);
    const unpacked = path.join(work, 'unpacked');
    mkdirSync(unpacked);
    extract(zipPath, unpacked);
    framework = path.join(unpacked, 'DashSDKFFI.xcframework');
    if (!existsSync(framework)) {
      throw new Error(`${names.zip} holds no DashSDKFFI.xcframework at its top level`);
    }
  } catch (error) {
    rmSync(work, { recursive: true, force: true });
    throw error;
  }
  return {
    work,
    framework,
    record: { xcframework: 'release', asset: names.zip, sha256: digest, builtCommit: commit },
  };
}

async function main(argv) {
  const packageRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
  const repoRoot = path.resolve(packageRoot, '..', '..');
  const sourcesPath = path.join('packages', 'swift-sdk', 'Sources', 'SwiftDashSDK');
  const sources = path.join(repoRoot, sourcesPath);
  const localFramework = path.join(repoRoot, 'packages', 'swift-sdk', 'DashSDKFFI.xcframework');
  const { version } = JSON.parse(readFileSync(path.join(packageRoot, 'package.json'), 'utf8'));
  const vendor = path.join(packageRoot, 'ios', 'vendor');

  if (!existsSync(sources)) {
    throw new Error(`missing ${sources}: run this from a checkout of the platform repository`);
  }

  let framework;
  let record;
  let work;
  if (argv.includes('--local')) {
    if (!existsSync(localFramework)) {
      throw new Error(`--local: no local build at ${localFramework}; run packages/swift-sdk/build_ios.sh first`);
    }
    framework = localFramework;
    record = { xcframework: 'local build', path: path.relative(repoRoot, localFramework) };
  } else {
    ({ work, framework, record } = await xcframeworkFromRelease(version, repoRoot, sourcesPath));
  }

  try {
    rmSync(vendor, { recursive: true, force: true });
    mkdirSync(vendor, { recursive: true });
    cpSync(sources, path.join(vendor, 'SwiftDashSDK'), { recursive: true });
    cpSync(framework, path.join(vendor, 'DashSDKFFI.xcframework'), { recursive: true, verbatimSymlinks: true });
    writeFileSync(
      path.join(vendor, 'SOURCE.json'),
      `${JSON.stringify({ packageVersion: version, swiftSources: sourcesPath, ...record }, null, 2)}\n`,
    );
  } finally {
    if (work !== undefined) {
      rmSync(work, { recursive: true, force: true });
    }
  }
  console.log(`ios/vendor ready: SwiftDashSDK sources and DashSDKFFI.xcframework (${record.xcframework})`);
}

if (process.argv[1] !== undefined && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main(process.argv.slice(2)).catch((error) => {
    console.error(`prepare-ios: ${error.message}`);
    process.exit(1);
  });
}
