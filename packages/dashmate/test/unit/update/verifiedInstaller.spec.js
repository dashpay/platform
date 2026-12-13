import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createHash } from 'node:crypto';
import lockfile from 'proper-lockfile';
import semver from 'semver';
import { DASHMATE_VERSION } from '../../../src/constants.js';
import { withPackageLock } from '../../../src/commands/package-upgrade.js';
import resolveUpdateCandidate from '../../../src/update/resolveUpdateCandidate.js';
import { parseManifest } from '../../../src/update/release/manifest.js';
import {
  assertFallbackAllowed, configuredPackage, exactPrerelease, installedPackage, runVerifiedTransaction,
} from '../../../src/update/installVerifiedPackage.js';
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

describe('verified package transaction', () => {
  const current = `${DASHMATE_VERSION}-1`;
  const next = semver.inc(DASHMATE_VERSION, 'patch');
  const bytes = Buffer.from('verified package payload');
  const digest = createHash('sha256').update(bytes).digest('hex');
  let directory;
  let version;
  let packageVersion;
  let state;
  let calls;
  let services;
  let manifestName;
  let readback;
  let refresh;
  let debHash;
  let source;
  const manual = { mode: 'manual', approvedMajor: semver.major(DASHMATE_VERSION), assertLock() {} };

  beforeEach(() => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), 'verified-installer-'));
    source = path.join(directory, 'dashmate.sources');
    fs.writeFileSync(source, 'URIs: https://apt.services.dash.org/dashmate\nSuites: testing\n');
    version = next;
    packageVersion = `${next}-1`;
    state = `install ok installed\t${current}\tamd64\n`;
    readback = 'install ok installed';
    refresh = true;
    debHash = digest;
    manifestName = undefined;
    calls = [];
    services = {
      stateDir: directory,
      sourcesDir: directory,
      signers: [],
      verify: (manifest) => ({ files: parseManifest(manifest) }),
      resolve: async () => ({ installableVersion: version, packageVersion }),
      fallbackGuard: async () => { calls.push('pin check'); },
      fetch: async (url, { destination } = {}) => {
        calls.push(url);
        if (url.endsWith('/releases.atom')) {
          return Buffer.from(`<link href="https://github.com/dashpay/platform/releases/tag/v${version}"/>`);
        }
        if (url.endsWith('/SHA256SUMS')) {
          const name = manifestName ?? `dashmate_${packageVersion.replace('~', '.')}_amd64.deb`;
          return Buffer.from(`${digest}  ${name}\n`);
        }
        fs.writeFileSync(destination, bytes, { flag: 'wx' });
        return debHash;
      },
      run: async (bin, args) => {
        if (args[0] === '--print-architecture') { return 'amd64'; }
        if (bin.endsWith('/dpkg-query')) { return state; }
        if (args[0] === '--simulate') { return ''; }
        if (args[0] === 'update') {
          if (!refresh) { throw new Error('Dash source down'); }
          return '';
        }
        if (args[0] === '--field') { return `Package: dashmate\nArchitecture: amd64\nVersion: ${packageVersion}\n`; }
        if (args[0] === '--compare-versions') { assert.deepEqual(args.slice(1), [packageVersion, 'gt', current]); return ''; }
        assert.equal(bin, '/usr/bin/apt-get');
        assert.equal(args[0], 'install');
        assert.ok(args.includes('--no-remove'));
        assert.deepEqual(fs.readFileSync(args.at(-1)), bytes);
        calls.push('apt install');
        state = `${readback}\t${packageVersion}\tamd64\n`;
        return '';
      },
    };
  });
  afterEach(() => fs.rmSync(directory, { recursive: true, force: true }));

  function install(options = manual) {
    const transaction = fs.mkdtempSync(path.join(directory, 'txn-'));
    return runVerifiedTransaction(options, transaction, services);
  }

  it('should wait for an active tick before a manual upgrade with enrollment off', async () => {
    const lockPath = path.join(directory, 'tick');
    const unlock = await lockfile.lock(lockPath, { realpath: false, lockfilePath: lockPath });
    const pending = withPackageLock(lockPath, (assertLock) => install({ ...manual, assertLock }), {
      retries: 50, factor: 1, minTimeout: 10,
    });
    await new Promise((done) => { setTimeout(done, 25); });
    assert.deepEqual(calls, []);
    await unlock();
    assert.equal((await pending).outcome, 'upgraded');
  });

  it('should install the exact testing prerelease using the apt pool spelling', async () => {
    version = '5.3.0-rc.2';
    packageVersion = '5.3.0~rc.2-1';
    const rows = [
      `  Installed: ${current}`, `  Candidate: ${packageVersion}`, '  Version table:',
      `     ${packageVersion} 500`, '        500 https://apt.services.dash.org/dashmate testing/main amd64 Packages',
      ` *** ${current} 100`, '        100 /var/lib/dpkg/status',
    ].join('\n');
    services.resolve = (options) => resolveUpdateCandidate({
      ...options,
      platform: 'linux',
      runCommand: async (bin) => {
        if (bin.endsWith('apt-cache')) { return rows; }
        return bin.endsWith('dpkg-query') ? 'ii ' : '';
      },
    });
    assert.equal((await install({ ...manual, prerelease: version })).version, version);
    assert.ok(calls.some((call) => call.endsWith('/dashmate_5.3.0~rc.2-1_amd64.deb')));
  });

  it('should refuse a prerelease missing from the configured suite', async () => {
    await assert.rejects(install({ ...manual, prerelease: '5.3.0-rc.2' }), /unavailable/);
    fs.writeFileSync(source, 'URIs: https://apt.services.dash.org/dashmate\nSuites: stable\n');
    await assert.rejects(install({ ...manual, prerelease: '5.3.0-rc.2' }), /testing suite/);
  });

  it('should refuse an unrequested prerelease on both manual and timer paths', async () => {
    version = '5.3.0-rc.2';
    for (const options of [manual, { mode: 'unattended', policy: 'major' }]) {
      await assert.rejects(install(options), /outside the approved version/);
    }
  });

  [
    ['another version', 'dashmate_99.1.0-1_amd64.deb'], ['another architecture', 'dashmate_5.3.0-1_arm64.deb'],
  ].forEach(([name, file]) => {
    it(`should reject a verified manifest for ${name} before downloading a package`, async () => {
      manifestName = file;
      await assert.rejects(install(), /does not name/);
      assert.ok(!calls.some((value) => value.endsWith('.deb')));
    });
  });

  it('should stop on altered apt bytes before executing any package', async () => {
    debHash = 'a'.repeat(64);
    await assert.rejects(install(), /SHA-256 differs/);
    assert.ok(!calls.includes('apt install'));
  });

  it('should refuse an interrupted unpack immediately and on the next tick', async () => {
    readback = 'install ok unpacked';
    await assert.rejects(install(), /fully configured/);
    await assert.rejects(configuredPackage(services.run, path.join(directory, 'package-install.json')), /fully configured/);
  });

  ['unreachable', 'stale'].forEach((failure) => {
    it(`should use a verified GitHub package when the primary is ${failure} and the soak has elapsed`, async () => {
      refresh = failure !== 'unreachable';
      services.resolve = async () => ({ state: 'up-to-date' });
      const timer = {
        mode: 'unattended',
        policy: 'patch',
        assertLock: () => calls.push('tick lock'),
        authorize: async () => ({ assertHeld: () => calls.push('leases held'), release: async () => calls.push('released') }),
      };
      const result = await install(timer);
      assert.equal(result.outcome, refresh ? 'up-to-date' : 'soaking');
      assert.ok(!calls.some((value) => value.endsWith('.deb')));
      const observations = path.join(directory, 'releases.json');
      const history = JSON.parse(fs.readFileSync(observations));
      Object.values(history.seen)[0].firstSeenAt -= 49 * 3600000;
      fs.writeFileSync(observations, JSON.stringify(history));
      assert.equal((await install(timer)).outcome, 'upgraded');
      assert.ok(calls.some((call) => call.includes('github.com') && call.endsWith('.deb')));
      assert.ok(calls.includes('pin check'));
      assert.deepEqual(calls.slice(-5), ['tick lock', 'leases held', 'tick lock', 'apt install', 'released']);
    });
  });
});
