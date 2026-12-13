import assert from 'node:assert/strict';
import { assertFallbackAllowed, exactPrerelease, installedPackage } from '../../../src/update/installVerifiedPackage.js';
import { assertSupportedInstall } from '../../../src/update/autoUpdateScheduler.js';
import { checkedRedirect, FEED_LIMIT, releaseVersions } from '../../../src/update/release/fetchRelease.js';

describe('verified installer', () => {
  const source = new URL('https://github.com/dashpay/platform/releases/download/v5.3.0/SHA256SUMS');
  it('should accept an exact rc version', () => assert.equal(exactPrerelease('5.3.0-rc.2'), '5.3.0-rc.2'));
  for (const version of ['5.3.0', 'latest', 'rc', '^5.3.0', '5.3.0-alpha.1', '5.3.0-dev.1', 'v5.3.0-rc.2']) {
    it(`should refuse prerelease selector ${version}`, () => assert.throws(() => exactPrerelease(version)));
  }
  it('should allow new GitHub asset hosts', () => {
    assert.equal(checkedRedirect(source, 'https://new.githubusercontent.com/object').hostname, 'new.githubusercontent.com');
  });
  it('should refuse an off-allowlist redirect', () => {
    assert.throws(() => checkedRedirect(source, 'https://githubusercontent.com.other.test/'));
    assert.throws(() => checkedRedirect(source, 'https://othergithubusercontent.com/'));
    assert.throws(() => checkedRedirect(new URL('https://apt.services.dash.org'), 'https://github.com/'));
  });
  it('should reject a feed above 2 MiB', () => {
    assert.throws(() => releaseVersions(Buffer.alloc(FEED_LIMIT + 1), '5.2.0', () => true));
  });
  it('should discover exact final release links only', () => {
    const links = ['v5.4.0', 'v5.3.0-rc.1', 'other/v6.0.0', 'v5.2.1', 'v5.1.0']
      .map((tag) => `<link href="https://github.com/dashpay/platform/releases/tag/${tag}" />`).join('\n');
    assert.deepEqual(releaseVersions(Buffer.from(links), '5.2.0', () => true), ['5.4.0', '5.2.1']);
  });
  it('should defer fallback on a custom apt pin', async () => {
    await assert.rejects(assertFallbackAllowed(async () => "P='/etc/apt/preferences'\nD='/etc/apt/preferences.d/'\n", {
      existsSync: () => false, readdirSync: () => ['dashmate.pref', 'local.pref'],
    }), /Custom apt pin/);
  });
  it('should refuse an unpacked but unconfigured package on readback', async () => {
    await assert.rejects(installedPackage(async (file) => (file.endsWith('dpkg') ? 'amd64\n'
      : 'install ok unpacked\t5.3.0-1\tamd64\n')), /fully configured/);
  });
  it('should refuse unattended npm on a writable global installation', () => {
    assert.throws(() => assertSupportedInstall({ method: 'npm' }, 1000, 'linux'), /npm uninstall -g/);
  });
});
