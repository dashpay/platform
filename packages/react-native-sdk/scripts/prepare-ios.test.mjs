// Unit tests of the checks in prepare-ios.mjs. No network: the download and
// extraction steps are not run here. Run with `node --test`.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';

import {
  exportSourcesAt,
  parseBuiltCommit,
  releaseAssetNames,
  releaseAssetUrl,
  requireSourcesBuiltAt,
  verifyChecksum,
} from './prepare-ios.mjs';

const zip = Buffer.from('not really a zip, but bytes to hash');
const digest = createHash('sha256').update(zip).digest('hex');

describe('prepare-ios', () => {
  it('should accept a download whose SHA-256 equals the published checksum', () => {
    assert.equal(verifyChecksum(zip, `${digest}\n`), digest);
    assert.equal(verifyChecksum(zip, digest.toUpperCase()), digest);
  });

  it('should refuse a download whose SHA-256 differs from the published checksum', () => {
    const other = createHash('sha256').update('other bytes').digest('hex');
    assert.throws(() => verifyChecksum(zip, other), /checksum mismatch/);
  });

  it('should refuse a checksum file that is not a SHA-256 digest', () => {
    assert.throws(() => verifyChecksum(zip, ''), /not a SHA-256 digest/);
    assert.throws(() => verifyChecksum(zip, digest.slice(1)), /not a SHA-256 digest/);
  });

  it('should name the release assets as release-swift-sdk.yml publishes them', () => {
    assert.deepEqual(releaseAssetNames('5.2.0-dev.1'), {
      zip: 'DashSDKFFI-5.2.0-dev.1.xcframework.zip',
      checksum: 'DashSDKFFI-5.2.0-dev.1.checksum.txt',
      commit: 'DashSDKFFI-5.2.0-dev.1.commit.txt',
    });
    assert.equal(
      releaseAssetUrl('5.2.0', 'DashSDKFFI-5.2.0.xcframework.zip'),
      'https://github.com/dashpay/platform/releases/download/v5.2.0/DashSDKFFI-5.2.0.xcframework.zip',
    );
  });

  it('should read the build commit record and refuse anything else', () => {
    const commit = '7916d518be3d0d2c0cc51ba4edf81371a1b0f30a';
    assert.equal(parseBuiltCommit(`${commit}\n`), commit);
    assert.throws(() => parseBuiltCommit('--upload-pack=touch /tmp/x'), /not a commit hash/);
    assert.throws(() => parseBuiltCommit(commit.slice(0, 12)), /not a commit hash/);
  });
});

/** A throwaway repository with one committed Swift file; returns its root and that commit. */
function sourcesRepository() {
  const root = mkdtempSync(path.join(tmpdir(), 'dash-rn-sdk-prepare-test-'));
  const git = (...args) => execFileSync(
    'git',
    ['-C', root, '-c', 'user.name=test', '-c', 'user.email=test@example.invalid', '-c', 'commit.gpgsign=false', ...args],
    { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] },
  );
  git('init', '--quiet');
  mkdirSync(path.join(root, 'Sources'));
  writeFileSync(path.join(root, 'Sources', 'A.swift'), 'let a = 1\n');
  writeFileSync(path.join(root, '.gitignore'), '*.generated.swift\n');
  git('add', 'Sources/A.swift', '.gitignore');
  git('commit', '--quiet', '-m', 'sources');
  return { root, commit: git('rev-parse', 'HEAD').trim(), git };
}

describe('prepare-ios source comparison', () => {
  it('should accept sources that are exactly the built revision', () => {
    const { root, commit } = sourcesRepository();
    try {
      requireSourcesBuiltAt(root, commit, 'Sources');
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it('should refuse a tracked file that changed since the built revision', () => {
    const { root, commit } = sourcesRepository();
    try {
      writeFileSync(path.join(root, 'Sources', 'A.swift'), 'let a = 2\n');
      assert.throws(() => requireSourcesBuiltAt(root, commit, 'Sources'), /differs from the revision/);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it('should refuse a file git does not track, ignored or not', () => {
    const { root, commit } = sourcesRepository();
    try {
      writeFileSync(path.join(root, 'Sources', 'Extra.swift'), 'let b = 1\n');
      assert.throws(() => requireSourcesBuiltAt(root, commit, 'Sources'), /Sources\/Extra\.swift/);
      rmSync(path.join(root, 'Sources', 'Extra.swift'));
      writeFileSync(path.join(root, 'Sources', 'B.generated.swift'), 'let c = 1\n');
      assert.throws(() => requireSourcesBuiltAt(root, commit, 'Sources'), /Sources\/B\.generated\.swift/);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it('should export the sources as the commit holds them, whatever the working tree and index say', () => {
    const { root, commit, git } = sourcesRepository();
    const destination = path.join(root, 'exported');
    try {
      // A change git is told to overlook passes the comparison ...
      git('update-index', '--assume-unchanged', 'Sources/A.swift');
      writeFileSync(path.join(root, 'Sources', 'A.swift'), 'let a = 666\n');
      requireSourcesBuiltAt(root, commit, 'Sources');
      // ... and an untracked file sits next to it.
      writeFileSync(path.join(root, 'Sources', 'B.generated.swift'), 'let c = 1\n');

      exportSourcesAt(root, commit, 'Sources', destination);

      assert.deepEqual(readdirSync(destination), ['A.swift']);
      assert.equal(readFileSync(path.join(destination, 'A.swift'), 'utf8'), 'let a = 1\n');
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it('should refuse to export a folder the commit does not hold', () => {
    const { root, commit } = sourcesRepository();
    const destination = path.join(root, 'exported');
    try {
      assert.throws(() => exportSourcesAt(root, commit, 'Missing', destination));
      assert.equal(existsSync(destination), false);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});
