// Unit tests of the checks in prepare-ios.mjs. No network: the download and
// extraction steps are not run here. Run with `node --test`.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { describe, it } from 'node:test';

import {
  parseBuiltCommit,
  releaseAssetNames,
  releaseAssetUrl,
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
