import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createHash } from 'node:crypto';
import fsPromises from 'node:fs/promises';
import http from 'node:http';
import https from 'node:https';
import lockfile from 'proper-lockfile';
import semver from 'semver';
import { withPackageLock } from '../../../src/commands/package-upgrade.js';
import resolveUpdateCandidate from '../../../src/update/resolveUpdateCandidate.js';
import createPackagePolicy from '../../../src/update/packagePolicy.js';
import { parseManifest } from '../../../src/update/release/manifest.js';
import installVerifiedPackage, {
  configuredPackage, emptyPrivateDirectory, exactPrerelease, installedPackage, packageFailure, previewPackage,
  publishEvidence, runVerifiedTransaction,
} from '../../../src/update/installVerifiedPackage.js';
import { verifyAptInstall } from '../../../src/update/release/aptHook.js';
import manualPackageUpgrade from '../../../src/update/manualPackageUpgrade.js';
import { defaultRunTransaction } from '../../../src/update/upgradePackage.js';
import { assertFallbackAllowed, dashSources } from '../../../src/update/release/aptPolicy.js';
import { assertSupportedInstall } from '../../../src/update/autoUpdateScheduler.js';
import {
  checkedRedirect, discoverReleases, FEED_LIMIT, fetchRelease, releaseVersions, retryAt,
} from '../../../src/update/release/fetchRelease.js';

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
  it('should limit Retry-After to five minutes through one day', () => {
    const now = Date.now();
    assert.equal(retryAt('999999999999', now), now + 86400000);
    assert.equal(retryAt('invalid', now), now + 300000);
    assert.equal(retryAt('3600', now), now + 3600000);
  });
  it('should abort a slow package transfer at its budget, close the file and remove the partial download', async () => {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'fetch-release-'));
    const destination = path.join(directory, 'dashmate.deb');
    const server = http.createServer((request, response) => {
      response.writeHead(200, { 'content-length': '1000000' });
      response.write(Buffer.alloc(4096));
    });
    await new Promise((listening) => { server.listen(0, '127.0.0.1', listening); });
    const { port } = server.address();
    const { get } = https;
    const { open } = fsPromises;
    let handle;
    https.get = (target, settings) => http.get(`http://127.0.0.1:${port}${target.pathname}`, {
      signal: settings.signal, timeout: settings.timeout,
    });
    fsPromises.open = async (...args) => {
      handle = await open(...args);
      return handle;
    };
    const start = performance.now();
    try {
      await assert.rejects(fetchRelease('https://apt.services.dash.org/dashmate/pool/main/d/dashmate/dashmate.deb', {
        cap: 2000000, destination, timeout: 300,
      }), (error) => {
        assert.match(error.message, /timed out/);
        assert.ok(error.nextAttempt > Date.now());
        return true;
      });
      assert.ok(performance.now() - start < 5000);
      assert.ok(handle, 'the transfer opened the destination');
      assert.equal(handle.fd, -1);
      assert.ok(!fs.existsSync(destination));
    } finally {
      https.get = get;
      fsPromises.open = open;
      server.closeAllConnections();
      server.close();
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });
  it('should scan a large whitespace-padded Atom link within the supervisor budget', () => {
    const feed = Buffer.from(`<link${' '.repeat(FEED_LIMIT - 128)}href="https://github.com/dashpay/platform/releases/tag/v5.2.1"/>`);
    const start = performance.now();
    assert.deepEqual(releaseVersions(feed, '5.2.0', () => true), ['5.2.1']);
    assert.ok(performance.now() - start < 1000);
  });
  it('should follow backports and prerelease cursors for five pages and retain pages before a failure', async () => {
    const tags = ['v5.2.4', 'v5.0.1', 'v5.4.0-rc.1', 'v5.3.2', 'v5.3.1', 'v5.3.0'];
    const notes = [];
    let page = 0;
    const fetch = async (url) => {
      if (page) { assert.ok(url.endsWith(`?after=${tags[page - 1]}`)); }
      const tag = tags[page++];
      return Buffer.from(`<link href="https://github.com/dashpay/platform/releases/tag/${tag}"/>`);
    };
    assert.deepEqual(await discoverReleases(fetch, '5.2.0', () => true, true, notes), ['5.3.2', '5.3.1', '5.2.4']);
    assert.equal(page, 5);
    page = 0;
    const fail = (url) => { if (page === 1) { throw new Error('offline'); } return fetch(url); };
    assert.deepEqual(await discoverReleases(fail, '5.2.0', () => true, true, notes), ['5.2.4']);
    assert.match(notes[0], /offline/);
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
      existsSync: () => false, readdirSync: () => ['local.pref'], readFileSync: () => Buffer.from('Package: dashmate:any\n'),
    }), /Custom apt pin/);
  });
  it('should allow unrelated Ubuntu preferences without bypassing pins that match dashmate', async () => {
    const preferences = ['Package: firefox*', 'Pin: origin example.org', 'Pin-Priority: 100', '',
      'Package: *', 'Pin: release o=UbuntuESMApps', 'Pin-Priority: 510'].join('\n');
    const files = { existsSync: () => false, readdirSync: () => ['ubuntu.pref'], readFileSync: () => Buffer.from(preferences) };
    const run = async () => "P='/etc/apt/preferences'\nD='/etc/apt/preferences.d/'\n";
    await assertFallbackAllowed(run, files);
    files.readFileSync = () => Buffer.from('Package: other dash*:any\nPin: version 5*\nPin-Priority: -1');
    await assert.rejects(assertFallbackAllowed(run, files), /Custom apt pin/);
  });

  const pinConfig = async () => "P='/etc/apt/preferences'\nD='/etc/apt/preferences.d/'\n";
  const pinFiles = (paragraph, filename = 'custom.pref') => ({
    existsSync: () => false,
    readdirSync: () => [filename],
    readFileSync: () => Buffer.from(paragraph),
  });
  for (const [name, content, filename] of [
    ['a later CRLF stanza', 'Package: firefox\r\nPin: version *\r\n\r\nPackage: dashmate\r\nPin: version *\r\n'],
    ['a wildcard architecture', 'Package: dashmate:*\nPin: version *'],
    ['an uppercase package pattern', 'Package: DASH*\nPin: version *'],
    ['a colon in the preference filename', 'Package: dashmate\nPin: version *', 'local:dash.pref'],
  ]) {
    it(`should respect a Dashmate pin with ${name}`, async () => {
      await assert.rejects(assertFallbackAllowed(pinConfig, pinFiles(content, filename)), /Custom apt pin/);
    });
  }

  it('should allow general pins for literal vendor origins and respect pins that could select Dashmate', async () => {
    const pin = (pattern, origin) => pinFiles(`Package: ${pattern}\nPin: origin ${origin}\nPin-Priority: 700`);
    await assertFallbackAllowed(pinConfig, pin('*', 'packages.microsoft.com'));
    await assertFallbackAllowed(pinConfig, pin('*:any', '"packages.microsoft.com"'));
    for (const origin of ['apt.services.dash.org', '"APT.SERVICES.DASH.ORG."', '*.org', '']) {
      await assert.rejects(assertFallbackAllowed(pinConfig, pin('*', origin)), /Custom apt pin/);
    }
    await assert.rejects(assertFallbackAllowed(pinConfig, pin('dashmate', 'packages.microsoft.com')), /Custom apt pin/);
  });

  it('should authenticate interactive sudo before retrying the fixed root command', async () => {
    const calls = [];
    const answer = await manualPackageUpgrade(5, '5.3.0-rc.2', {
      root: false,
      interactive: true,
      run: async (file, args, options) => {
        calls.push([file, args]);
        assert.deepEqual(Object.keys(options.env).sort(), ['LC_ALL', 'PATH']);
        if (calls.length === 1) { throw Object.assign(new Error('expired'), { code: 1, stderr: 'sudo: a password is required\n' }); }
        return '{"outcome":"up-to-date"}';
      },
      authenticate: (file, args, settings) => { assert.equal(settings.stdio, 'inherit'); calls.push([file, args]); },
    });
    assert.equal(answer.outcome, 'up-to-date');
    assert.deepEqual(calls[0], calls[2]);
    assert.deepEqual(calls[1], ['/usr/bin/sudo', ['-v']]);
    assert.deepEqual(calls[0][1].slice(0, 4), ['-n', '--', '/usr/bin/env', '-i']);
  });

  it('should re-enter the installed helper with the same consent after a competing tick', async () => {
    const invocations = [];
    const result = await manualPackageUpgrade(6, '6.0.0-rc.1', {
      root: true,
      run: async (file, args) => {
        invocations.push([file, args]);
        return invocations.length === 1 ? '{"outcome":"retry-installed"}' : '{"outcome":"upgraded"}';
      },
    });
    assert.equal(result.outcome, 'upgraded');
    assert.deepEqual(invocations[0], invocations[1]);
  });

  it('should drain verbose commands and retain bounded stdout and stderr tails', async () => {
    const script = "process.stdout.write('x'.repeat(2000000) + 'done'); process.stderr.write('y'.repeat(2000000) + 'done')";
    const result = await defaultRunTransaction(process.execPath, ['-e', script], { env: {}, timeout: 15000 });
    assert.equal(result.exitCode, 0);
    for (const tail of [result.stdout, result.stderr]) {
      assert.ok(tail.endsWith('done') && tail.length < 5000);
    }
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
  // A final release, whatever the package version is: only an explicit request installs a prerelease.
  const dashmateVersion = '5.2.0';
  const current = `${dashmateVersion}-1`;
  const next = semver.inc(dashmateVersion, 'patch');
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
  const policy = createPackagePolicy([{ mode: 'patches' }], { version: dashmateVersion });
  const wide = createPackagePolicy([{ mode: 'all' }], { version: dashmateVersion });
  const metadata = (v) => Buffer.from(JSON.stringify({ version: v, protocolVersion: 16 }));
  const manifestFor = (v, name) => Buffer.from(`${createHash('sha256').update(metadata(v)).digest('hex')}  dashmate-release.json\n${digest}  ${name}\n`);
  const manual = { mode: 'manual', approvedMajor: semver.major(dashmateVersion), assertLock() {} };

  beforeEach(() => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), 'verified-installer-'));
    source = path.join(directory, 'dashmate.sources');
    fs.writeFileSync(source, 'Types: deb\nURIs: https://apt.services.dash.org/dashmate\nSuites: testing\n');
    version = next;
    packageVersion = `${next}-1`;
    state = `install ok installed\t${current}\tamd64\n`;
    readback = 'install ok installed';
    refresh = true;
    debHash = digest;
    manifestName = undefined;
    calls = [];
    services = {
      dashmateVersion,
      stateDir: directory,
      transaction: async (bin, args, { onSpawn }) => {
        if (args[0] !== '--audit') {
          onSpawn();
          await services.run(bin, args);
        }
        return { exitCode: 0, stdout: '', stderr: '' };
      },
      signers: [{ id: 'a' }, { id: 'b' }],
      verify: (manifest) => ({ files: parseManifest(manifest), approved: ['a', 'b'] }),
      resolve: async () => ({ installableVersion: version, packageVersion }),
      fallbackGuard: async () => { calls.push('pin check'); },
      fetch: async (url, { destination } = {}) => {
        calls.push(url);
        if (url.endsWith('/releases.atom')) {
          return Buffer.from(`<link href="https://github.com/dashpay/platform/releases/tag/v${version}"/>`);
        }
        if (url.includes('/SHA256SUMS.')) { return Buffer.from('signature'); }
        const release = url.split('/download/v')[1]?.split('/')[0];
        if (url.endsWith('/dashmate-release.json')) { return metadata(release); }
        if (url.endsWith('/SHA256SUMS')) {
          const name = manifestName ?? `dashmate_${packageVersion.replace('~', '.')}_amd64.deb`;
          return manifestFor(release, name);
        }
        fs.writeFileSync(destination, bytes, { flag: 'wx' });
        return debHash;
      },
      run: async (bin, args) => {
        if (args[0] === 'indextargets') {
          const suite = /^Suites: (.+)$/m.exec(fs.readFileSync(source, 'utf8'))[1];
          return `https://apt.services.dash.org/dashmate/|${suite}|${source}:1`;
        }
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

  it('should make no requests without a policy or with only one enrolled signer', async () => {
    const reject = () => assert.fail('unexpected request');
    Object.assign(services, { fetch: reject, run: reject, resolve: reject });
    assert.equal((await install({ mode: 'unattended', policy: null })).outcome, 'not-locked-in');
    services.signers.pop();
    assert.equal((await install({ mode: 'unattended', policy })).outcome, 'awaiting-signers');
  });

  it('should request two approvals and recheck them after authorizing the signed metadata', async () => {
    const approved = ['a', 'b'];
    const thresholds = [];
    services.verify = (manifest, signatures, { threshold }) => {
      thresholds.push(threshold);
      return { files: parseManifest(manifest), approved };
    };
    const timer = {
      mode: 'unattended',
      policy,
      assertLock() {},
      authorize: ({ metadata: signed }) => {
        assert.equal(signed.version, next);
        assert.equal(signed.protocolVersion, 16);
        approved.pop();
        return { assertHeld() {}, release() {} };
      },
    };
    assert.equal((await install(timer)).outcome, 'soaking');
    const file = path.join(directory, 'releases.json');
    const history = JSON.parse(fs.readFileSync(file));
    Object.values(history.approvals)[0].since -= 7 * 3600000;
    fs.writeFileSync(file, JSON.stringify(history));
    await assert.rejects(install(timer), /Insufficient distinct release approvals at install/);
    assert.deepEqual(thresholds, [2, 2]);
    assert.ok(!calls.includes('apt install'));
    assert.ok(!fs.existsSync(path.join(directory, 'evidence')));
  });

  it('should prefer the ready lock-in release on feed page two over a patch on page one', async () => {
    const patch = next;
    version = semver.inc(next, 'minor');
    packageVersion = `${version}-1`;
    services.resolve = async () => ({ state: 'up-to-date' });
    const { fetch } = services;
    const feed = (v) => Buffer.from(`<link href="https://github.com/dashpay/platform/releases/tag/v${v}"/>`);
    services.fetch = (url, opts) => {
      if (url.endsWith('/releases.atom')) { return feed(patch); }
      if (url.endsWith(`?after=v${patch}`)) { return feed(version); }
      if (url.includes('?after=')) { return Buffer.from(''); }
      if (url.endsWith(`/v${patch}/SHA256SUMS`)) { return manifestFor(patch, `dashmate_${patch}-1_amd64.deb`); }
      return fetch(url, opts);
    };
    const row = { mode: 'patches', lockInApplies: true, lockIn: { latest: 15, nextEpoch: 16 } };
    const timer = {
      mode: 'unattended',
      policy: createPackagePolicy([row], { version: dashmateVersion, protocolVersion: 15 }),
      assertLock() {},
      authorize: () => ({ assertHeld() {}, release() {} }),
    };
    assert.equal((await install(timer)).version, version);
    const file = path.join(directory, 'releases.json');
    const history = JSON.parse(fs.readFileSync(file));
    for (const entry of Object.values(history.approvals)) { entry.since -= 73 * 3600000; }
    fs.writeFileSync(file, JSON.stringify(history));
    assert.equal((await install(timer)).version, version);
    assert.ok(calls.includes('apt install'));
  });

  it('should retry the interrupted release first after a rate limit', async () => {
    const newer = semver.inc(next, 'patch');
    const { fetch } = services;
    const visited = [];
    services.resolve = async () => ({ state: 'up-to-date' });
    services.fetch = (url, opts) => {
      if (url.endsWith('releases.atom')) {
        return Buffer.from([newer, next].map((v) => `<link href="https://github.com/dashpay/platform/releases/tag/v${v}"/>`).join(''));
      }
      if (url.endsWith('/SHA256SUMS')) {
        const v = url.split('/download/v')[1].split('/')[0];
        visited.push(v);
        if (visited.length === 2) { throw Object.assign(new Error('limited'), { nextAttempt: Date.now() + 60000 }); }
        return manifestFor(v, `dashmate_${v}-1_amd64.deb`);
      }
      return fetch(url, opts);
    };
    const timer = { mode: 'unattended', policy };
    assert.equal((await install(timer)).outcome, 'soaking');
    assert.deepEqual(visited, [newer, next]);
    await install(timer);
    assert.deepEqual(visited, [newer, next, next, newer]);
  });

  it('should return to a ready release when the patch below it always fails', async function it() {
    version = semver.inc(next, 'minor');
    packageVersion = `${version}-1`;
    const now = Date.now();
    const clock = this.sinon.stub(Date, 'now').returns(now);
    const { fetch } = services;
    services.resolve = async () => ({ state: 'up-to-date' });
    services.fetch = (url, opts) => {
      if (url.endsWith('releases.atom')) {
        const links = [version, next].map((v) => `<link href="https://github.com/dashpay/platform/releases/tag/v${v}"/>`);
        return Buffer.from(links.join(''));
      }
      if (url.endsWith(`/v${next}/SHA256SUMS`)) {
        throw Object.assign(new Error('limited'), { nextAttempt: Date.now() + 60000 });
      }
      return fetch(url, opts);
    };
    const timer = {
      mode: 'unattended',
      policy: wide,
      assertLock() {},
      authorize: () => ({ assertHeld() {}, release() {} }),
    };
    assert.equal((await install(timer)).outcome, 'soaking');
    clock.returns(now + 72 * 3600000);
    await assert.rejects(install(timer), /limited/);
    clock.returns(now + 78 * 3600000);
    assert.equal((await install(timer)).version, version);
    assert.ok(calls.includes('apt install'));
  });

  it('should resume past a failing GitHub release even when apt checks an older patch first', async function it() {
    const unavailable = semver.inc(next, 'patch');
    version = semver.inc(next, 'minor');
    packageVersion = `${version}-1`;
    const now = Date.now();
    const clock = this.sinon.stub(Date, 'now').returns(now);
    const { fetch, verify } = services;
    services.resolve = async ({ below }) => {
      if (!below) { return { installableVersion: version, packageVersion }; }
      if (below === packageVersion) { return { installableVersion: next, packageVersion: `${next}-1` }; }
      return { state: 'up-to-date' };
    };
    services.fetch = (url, opts) => {
      if (url.endsWith('/releases.atom')) {
        return Buffer.from(`<link href="https://github.com/dashpay/platform/releases/tag/v${unavailable}"/>`);
      }
      if (url.endsWith(`/v${unavailable}/SHA256SUMS`)) {
        throw Object.assign(new Error('limited'), { nextAttempt: Date.now() + 60000 });
      }
      if (url.endsWith(`/v${next}/SHA256SUMS`)) { return manifestFor(next, `dashmate_${next}-1_amd64.deb`); }
      return fetch(url, opts);
    };
    services.verify = (manifest) => {
      if (manifest.includes(`_${next}-1_`)) {
        throw Object.assign(new Error('held'), { code: 'INSUFFICIENT_SIGNATURES', approved: ['a'], required: 2 });
      }
      return verify(manifest);
    };
    const timer = {
      mode: 'unattended',
      policy: wide,
      assertLock() {},
      authorize: () => ({ assertHeld() {}, release() {} }),
    };
    assert.equal((await install(timer)).outcome, 'soaking');
    clock.returns(now + 72 * 3600000);
    assert.equal((await install(timer)).outcome, 'awaiting-signatures');
    clock.returns(now + 78 * 3600000);
    assert.equal((await install(timer)).version, version);
    assert.ok(calls.includes('apt install'));
  });

  it('should discard the clock when a signature disappears and ignore legacy records', async () => {
    const file = path.join(directory, 'releases.json');
    const timer = { mode: 'unattended', policy };
    await install();
    assert.equal(fs.existsSync(file), false);
    state = `install ok installed\t${current}\tamd64\n`;
    const hash = createHash('sha256').update(manifestFor(version, `dashmate_${packageVersion}_amd64.deb`)).digest('hex');
    const legacy = { version, firstSeenAt: Date.now() - 73 * 3600000, lastSeenAt: Date.now() };
    fs.writeFileSync(file, JSON.stringify({ seen: { [hash]: legacy } }));
    assert.equal(previewPackage({ state: 'up-to-date' }, policy, file, dashmateVersion).outcome, 'up-to-date');
    assert.equal((await install(timer)).outcome, 'soaking');
    services.verify = () => { throw Object.assign(new Error('one'), { code: 'INSUFFICIENT_SIGNATURES', approved: ['a'], required: 2 }); };
    assert.equal((await install(timer)).outcome, 'awaiting-signatures');
    assert.deepEqual(JSON.parse(fs.readFileSync(file)), { approvals: {} });
  });

  it('should reject a metadata digest mismatch without starting the waiting period', async () => {
    const { fetch } = services;
    services.fetch = (url, options) => (url.endsWith('dashmate-release.json') ? Buffer.from('{}') : fetch(url, options));
    await assert.rejects(install({ mode: 'unattended', policy }), /metadata SHA-256/);
    assert.equal(fs.existsSync(path.join(directory, 'releases.json')), false);
  });

  it('should scan below twelve single approvals and resume below an interrupted release before wrapping', async () => {
    const file = path.join(directory, 'releases.json');
    const timer = { mode: 'unattended', policy, assertLock() {}, authorize: () => ({ assertHeld() {}, release() {} }) };
    const versions = Array.from({ length: 12 }, (_, i) => `${semver.major(next)}.${semver.minor(next)}.${50 - i}`);
    const list = [...versions, next];
    const visited = [];
    services.resolve = async ({ below }) => {
      const i = below ? list.findIndex((v) => below === `${v}-1`) + 1 : 0;
      return i === list.length ? { state: 'up-to-date' } : { installableVersion: list[i], packageVersion: `${list[i]}-1` };
    };
    const { fetch } = services;
    services.fetch = (url, opts) => {
      if (url.endsWith('/SHA256SUMS')) {
        const v = url.split('/download/v')[1].split('/')[0];
        visited.push(v);
        return manifestFor(v, `dashmate_${v}-1_amd64.deb`);
      }
      return fetch(url, opts);
    };
    const { verify } = services;
    services.verify = (manifest) => {
      if (!manifest.toString().includes(`_${next}-1_`)) {
        throw Object.assign(new Error('held'), { code: 'INSUFFICIENT_SIGNATURES', approved: ['a'], required: 2 });
      }
      return verify(manifest);
    };
    fs.writeFileSync(file, JSON.stringify({ resumeBelow: versions[3] }));
    assert.equal((await install(timer)).outcome, 'awaiting-signatures');
    assert.deepEqual(visited, [...list.slice(4), ...list.slice(0, 4)]);
    const history = JSON.parse(fs.readFileSync(file));
    assert.equal(history.resumeBelow, undefined);
    Object.values(history.approvals)[0].since -= 7 * 3600000;
    fs.writeFileSync(file, JSON.stringify(history));
    assert.equal((await install(timer)).version, next);
  });

  it('should use the next ready apt version when a pin forbids the relabelled GitHub copy', async () => {
    const higher = semver.inc(next, 'patch');
    const timer = { mode: 'unattended', policy, assertLock() {}, authorize: () => ({ assertHeld() {}, release() {} }) };
    const { fetch } = services;
    services.resolve = async ({ below }) => {
      if (below === packageVersion) { return { state: 'up-to-date' }; }
      return below ? { installableVersion: next, packageVersion }
        : { installableVersion: higher, packageVersion: `1:${higher}-1` };
    };
    services.fetch = (url, opts) => {
      if (url.endsWith('/releases.atom')) {
        return Buffer.from(`<link href="https://github.com/dashpay/platform/releases/tag/v${higher}"/>`);
      }
      if (url.endsWith(`/v${higher}/SHA256SUMS`)) { return manifestFor(higher, `dashmate_${higher}-1_amd64.deb`); }
      return fetch(url, opts);
    };
    let guarded = false;
    services.fallbackGuard = () => {
      guarded = true;
      throw Object.assign(new Error('pinned'), { outcome: 'deferred' });
    };
    assert.equal((await install(timer)).outcome, 'soaking');
    const file = path.join(directory, 'releases.json');
    const history = JSON.parse(fs.readFileSync(file));
    for (const entry of Object.values(history.approvals)) { entry.since -= 7 * 3600000; }
    fs.writeFileSync(file, JSON.stringify(history));
    assert.equal((await install(timer)).version, next);
    assert.ok(guarded);
  });

  it('should prefer ready protocol progress over fresh releases and keep scanning outside the ceiling', async () => {
    const target = semver.inc(dashmateVersion, 'minor');
    const newer = semver.inc(target, 'patch');
    const future = semver.inc(target, 'minor');
    const list = [future, newer, target];
    const row = { mode: 'on-lock-in', lockInApplies: true, lockIn: { latest: 15, nextEpoch: 16 } };
    const timer = {
      mode: 'unattended',
      policy: createPackagePolicy([row], { version: dashmateVersion, protocolVersion: 15 }),
      assertLock() {},
      authorize: () => ({ assertHeld() {}, release() {} }),
    };
    version = target;
    packageVersion = `${target}-1`;
    const { fetch } = services;
    services.resolve = async ({ below }) => {
      const i = below ? list.findIndex((v) => below === `${v}-1`) + 1 : 0;
      return i === list.length ? { state: 'up-to-date' } : { installableVersion: list[i], packageVersion: `${list[i]}-1` };
    };
    services.fetch = (url, opts) => {
      if (url.includes('releases.atom')) { return Buffer.from(''); }
      const v = url.split('/download/v')[1]?.split('/')[0];
      const data = Buffer.from(JSON.stringify({ version: v, protocolVersion: v === future ? 17 : 16 }));
      if (url.endsWith('/dashmate-release.json')) { return data; }
      if (url.endsWith('/SHA256SUMS')) {
        const hash = createHash('sha256').update(data).digest('hex');
        return Buffer.from(`${hash}  dashmate-release.json\n${digest}  dashmate_${v}-1_amd64.deb\n`);
      }
      return fetch(url, opts);
    };
    assert.equal((await install(timer)).outcome, 'outside-policy');
    const file = path.join(directory, 'releases.json');
    const history = JSON.parse(fs.readFileSync(file));
    Object.values(history.approvals).find((entry) => entry.version === target).since -= 72 * 3600000;
    fs.writeFileSync(file, JSON.stringify(history));
    assert.equal((await install(timer)).version, target);
    state = `install ok installed\t${current}\tamd64\n`;
    assert.equal((await install({ ...timer, policy: wide })).version, target);
  });

  it('should clear a pre-unpack receipt when the previous package is still configured', async () => {
    const receipt = path.join(directory, 'package-install.json');
    fs.writeFileSync(receipt, JSON.stringify({ version: packageVersion, previous: current, arch: 'amd64' }));
    assert.equal((await configuredPackage(services.run, receipt)).version, current);
    assert.ok(!fs.existsSync(receipt));
  });

  it('should ignore unattended backoff on explicit manual upgrade', async () => {
    fs.writeFileSync(path.join(directory, 'releases.json'), JSON.stringify({ nextAttempt: Date.now() + 1000000 }));
    assert.equal((await install()).outcome, 'upgraded');
  });

  it('should preserve apply when apt is current and a newer release has no approvals', async () => {
    services.resolve = async () => ({ state: 'up-to-date', details: { newerOutsidePolicy: '9.0.0' } });
    services.verify = () => { throw new Error('Insufficient hybrid release signatures'); };
    const result = await install({ mode: 'unattended', policy });
    assert.equal(result.outcome, 'up-to-date');
    assert.match(result.message, /Insufficient hybrid/);
    assert.equal(result.newerOutsidePolicy, '9.0.0');
  });

  it('should isolate effective suites in a renamed Deb822 file with multiple sources', async () => {
    const renamed = path.join(directory, 'custom.sources');
    const repo = 'https://apt.services.dash.org/dashmate';
    fs.writeFileSync(renamed, [
      `Types: deb\nEnabled: no\nURIs: ${repo}\nSuites: ignored\nComponents: main`,
      `Types: deb deb-src\nURIs: https://other.example ${repo}\nSuites: stable testing dev\nSigned-By: /etc/keys.gpg\nComponents: main`,
    ].join('\n\n'));
    const sources = await dashSources(async () => ['stable', 'testing', 'dev'].map((suite) => `${repo}/|${suite}|${renamed}:2`).join('\n'), directory, 'amd64');
    assert.deepEqual(sources.suites, ['stable', 'testing', 'dev']);
    const content = fs.readFileSync(path.join(sources.parts, fs.readdirSync(sources.parts)[0]), 'utf8');
    assert.match(content, /Signed-By: \/etc\/keys.gpg/);
    assert.doesNotMatch(content, /other.example|deb-src|ignored/);
  });

  it('should preview soak read-only using the verified package and the selected policy', () => {
    const file = path.join(directory, 'releases.json');
    const candidate = {
      state: 'update-available', installableVersion: version, packageVersion, details: { newerOutsidePolicy: '8.0.0' },
    };
    assert.equal(previewPackage(candidate, policy, file, dashmateVersion).outcome, 'soaking');
    assert.ok(!fs.existsSync(file));
    const seen = { version, packageVersion, since: Date.now() - 7 * 3600000, lastSeenAt: Date.now() };
    const content = JSON.stringify({ approvals: { [digest]: seen } });
    fs.writeFileSync(file, content);
    assert.equal(previewPackage(candidate, policy, file, dashmateVersion).outcome, 'update-available');
    const preview = previewPackage(candidate, wide, file, dashmateVersion);
    assert.equal(preview.outcome, 'update-available');
    assert.equal(preview.newerOutsidePolicy, '8.0.0');
    assert.equal(fs.readFileSync(file, 'utf8'), content);
  });

  it('should expire week-old observations for both apt and fallback dry-runs', () => {
    const file = path.join(directory, 'releases.json');
    const weekAgo = Date.now() - 7 * 24 * 3600000;
    const expired = { version, packageVersion, since: weekAgo, lastSeenAt: weekAgo };
    const content = JSON.stringify({ approvals: { [digest]: expired } });
    fs.writeFileSync(file, content);
    assert.equal(previewPackage({ state: 'update-available', installableVersion: version, packageVersion }, policy, file, dashmateVersion).outcome, 'soaking');
    assert.equal(previewPackage({ state: 'up-to-date' }, policy, file, dashmateVersion).outcome, 'up-to-date');
    assert.equal(fs.readFileSync(file, 'utf8'), content);
  });

  it('should preview a locally verified fallback once apt is stale without changing its observation', () => {
    const file = path.join(directory, 'releases.json');
    const candidate = { state: 'up-to-date', details: { newerOutsidePolicy: '9.0.0' } };
    const now = Date.now();
    const observation = { version, packageVersion, since: now - 7 * 3600000, lastSeenAt: now };
    fs.writeFileSync(file, JSON.stringify({ approvals: { [digest]: observation } }));
    assert.equal(previewPackage(candidate, policy, file, dashmateVersion).outcome, 'soaking');
    observation.since = now - 49 * 3600000;
    const content = JSON.stringify({ approvals: { [digest]: observation } });
    fs.writeFileSync(file, content);
    const preview = previewPackage(candidate, policy, file, dashmateVersion);
    assert.equal(preview.outcome, 'update-available');
    assert.ok(preview.message.includes(version));
    assert.equal(preview.newerOutsidePolicy, '9.0.0');
    assert.equal(previewPackage(candidate, wide, file, dashmateVersion).outcome, 'update-available');
    assert.equal(fs.readFileSync(file, 'utf8'), content);
  });

  it('should audit dpkg before dependency preparation and report dependency recovery if satisfy fails', async () => {
    const order = [];
    const { transaction, run } = services;
    services.transaction = (bin, args, options) => {
      order.push(args[0]);
      return transaction(bin, args, options);
    };
    services.run = (bin, args) => {
      if (args[0] === '--simulate') { throw new Error('missing dependency'); }
      if (args[0] === '--field' && args.length === 3) { return args[2] === 'Depends' ? 'gpgv' : ''; }
      if (args.includes('satisfy')) {
        order.push('satisfy');
        const failure = new Error(`Command failed: ${bin} ${args.join(' ')}`);
        throw Object.assign(failure, { stderr: '\x1b[31mUnmet dependencies\x1b[0m' });
      }
      return run(bin, args);
    };
    await assert.rejects(install(), (error) => {
      assert.deepEqual(order, ['--audit', 'satisfy']);
      assert.match(error.message, /Unmet dependencies/);
      assert.match(error.message, /sudo apt-get --simulate --fix-broken install/);
      assert.ok(!error.message.includes('\x1b'));
      assert.equal(packageFailure(error).packageState, 'unchanged');
      return true;
    });
    assert.ok(!calls.includes('apt install'));
  });

  it('should require a clean dpkg audit including stderr even when it exits zero', async () => {
    services.transaction = async () => ({ stdout: '', stderr: 'broken', exitCode: 0 });
    await assert.rejects(install(), /dpkg --configure -a/);
    assert.ok(!calls.includes('apt install'));
  });

  it('should classify sanitized failures using the previous configured package after apt starts', async () => {
    const output = `${'x'.repeat(10000)}\x1b[31mdependency broken\x1b[0m`;
    services.transaction = async (bin, args, options) => {
      if (args[0] === '--audit') { return { stdout: '', stderr: '', exitCode: 0 }; }
      options.onSpawn();
      return { stdout: '', stderr: output, exitCode: 100 };
    };
    await assert.rejects(install(), (error) => {
      const result = packageFailure(error);
      assert.equal(result.packageState, 'unchanged');
      assert.equal(result.stage, 'apt-install');
      assert.ok(!result.message.includes('\x1b') && result.message.length < 4100);
      assert.match(result.message, /fix-broken/);
      return true;
    });
  });

  it('should release peer-home leases at spawn and cap apt by the remaining tick deadline', async () => {
    const deadline = Date.now() + 30000;
    const approve = {
      mode: 'unattended',
      policy,
      deadline,
      assertLock() {},
      authorize: async () => ({ assertHeld() {}, release: () => calls.push('leases released') }),
    };
    assert.equal((await install(approve)).outcome, 'soaking');
    const observations = path.join(directory, 'releases.json');
    const history = JSON.parse(fs.readFileSync(observations));
    Object.values(history.approvals)[0].since -= 7 * 3600000;
    fs.writeFileSync(observations, JSON.stringify(history));
    services.transaction = async (file, args, settings) => {
      assert.deepEqual(Object.keys(settings.env).sort(), ['DEBIAN_FRONTEND', 'LC_ALL', 'PATH']);
      assert.ok(!('APT_CONFIG' in settings.env) && !('NODE_OPTIONS' in settings.env));
      if (file.endsWith('apt-get')) {
        assert.ok(settings.timeout > 0 && settings.timeout <= 30000);
        settings.onSpawn();
        await Promise.resolve();
        assert.ok(calls.includes('leases released'));
        await services.run(file, args);
      }
      return { exitCode: 0, stdout: '', stderr: '' };
    };
    assert.equal((await install(approve)).outcome, 'upgraded');
    assert.equal(calls.filter((call) => call === 'leases released').length, 1);
  });

  it('should recheck fallback pins after downloading and before launching apt', async () => {
    refresh = false;
    let checks = 0;
    services.fallbackGuard = () => {
      checks += 1;
      if (checks === 2) { throw new Error('Custom apt pin'); }
    };
    await assert.rejects(install(), /Custom apt pin/);
    assert.ok(!calls.includes('apt install'));
  });

  it('should find an older fully soaked candidate below the newest final', async () => {
    refresh = false;
    const newer = semver.inc(next, 'patch');
    const { fetch } = services;
    services.fetch = (url, opts) => {
      if (url.endsWith('releases.atom')) {
        return Buffer.from([newer, next].map((v) => `<link href="https://github.com/dashpay/platform/releases/tag/v${v}"/>`).join(''));
      }
      if (url.includes(`/v${newer}/SHA256SUMS`)) { return manifestFor(newer, `dashmate_${newer}-1_amd64.deb`); }
      return fetch(url, opts);
    };
    const timer = { mode: 'unattended', policy, assertLock() {}, authorize: () => ({ assertHeld() {}, release() {} }) };
    assert.equal((await install(timer)).outcome, 'soaking');
    const file = path.join(directory, 'releases.json');
    const history = JSON.parse(fs.readFileSync(file));
    Object.values(history.approvals).find((v) => v.version === next).since -= 7 * 3600000;
    fs.writeFileSync(file, JSON.stringify(history));
    assert.equal((await install(timer)).version, next);
  });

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
    fs.writeFileSync(source, 'Types: deb\nURIs: https://apt.services.dash.org/dashmate\nSuites: stable\n');
    await assert.rejects(install({ ...manual, prerelease: '5.3.0-rc.2' }), /testing suite/);
  });

  it('should refuse an unrequested prerelease on both manual and timer paths', async () => {
    version = '5.3.0-rc.2';
    for (const options of [manual, { mode: 'unattended', policy: wide }]) {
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

  it('should report a bad digest on a verified fallback when the refreshed apt index is stale', async () => {
    services.resolve = async () => ({ state: 'up-to-date' });
    const timer = { mode: 'unattended', policy };
    assert.equal((await install(timer)).outcome, 'soaking');
    const file = path.join(directory, 'releases.json');
    const history = JSON.parse(fs.readFileSync(file));
    Object.values(history.approvals)[0].since -= 49 * 3600000;
    fs.writeFileSync(file, JSON.stringify(history));
    debHash = 'b'.repeat(64);
    await assert.rejects(install(timer), /SHA-256 differs/);
    assert.ok(!calls.includes('apt install'));
  });

  it('should refuse an interrupted unpack immediately and on the next tick', async () => {
    readback = 'install ok unpacked';
    await assert.rejects(install(), (error) => {
      assert.match(error.message, /fully configured/);
      assert.equal(packageFailure(error).packageState, 'uncertain');
      assert.equal(packageFailure(error).stage, 'verify-installed');
      return true;
    });
    await assert.rejects(configuredPackage(services.run, path.join(directory, 'package-install.json')), /fully configured/);
  });

  ['unreachable', 'stale'].forEach((failure) => {
    it(`should use a verified GitHub package when the primary is ${failure} and the soak has elapsed`, async () => {
      refresh = failure !== 'unreachable';
      services.resolve = async () => ({ state: 'up-to-date' });
      const timer = {
        mode: 'unattended',
        policy,
        assertLock: () => calls.push('tick lock'),
        authorize: async () => ({ assertHeld: () => calls.push('leases held'), release: async () => calls.push('released') }),
      };
      const result = await install(timer);
      assert.equal(result.outcome, 'soaking');
      assert.ok(!calls.some((value) => value.endsWith('.deb')));
      const observations = path.join(directory, 'releases.json');
      const history = JSON.parse(fs.readFileSync(observations));
      Object.values(history.approvals)[0].since -= 49 * 3600000;
      fs.writeFileSync(observations, JSON.stringify(history));
      assert.equal((await install(timer)).outcome, 'upgraded');
      assert.ok(calls.some((call) => call.includes('github.com') && call.endsWith('.deb')));
      assert.ok(calls.includes('pin check'));
      // Check before staging, after staging and after flushing the receipt.
      assert.deepEqual(calls.slice(-10), [
        'tick lock', 'pin check', 'leases held', 'tick lock', 'leases held', 'tick lock',
        'leases held', 'tick lock', 'apt install', 'released',
      ]);
    });
  });

  describe('apt pool and index poisoning', () => {
    const pool = 'https://apt.services.dash.org/';
    const githubDeb = (v) => `https://github.com/dashpay/platform/releases/download/v${v}/dashmate_${v}-1_amd64.deb`;
    const observations = () => path.join(directory, 'releases.json');
    const backoff = () => JSON.parse(fs.readFileSync(observations())).nextAttempt;
    const timer = (extra = {}) => ({
      mode: 'unattended',
      policy,
      assertLock() {},
      authorize: async () => ({ assertHeld() {}, release() {} }),
      ...extra,
    });
    function age(hours) {
      const history = JSON.parse(fs.readFileSync(observations()));
      Object.keys(history.approvals).forEach((hash) => { history.approvals[hash].since -= hours * 3600000; });
      fs.writeFileSync(observations(), JSON.stringify(history));
    }
    function failPool(failure) {
      const { fetch } = services;
      services.fetch = async (url, settings = {}) => {
        if (url.startsWith(pool)) {
          calls.push(url);
          return failure(settings);
        }
        return fetch(url, settings);
      };
    }

    describe('when apt offers an unsigned higher version', () => {
      const fake = `${semver.major(next)}.${semver.minor(next)}.999`;
      beforeEach(() => {
        const { fetch } = services;
        services.resolve = async () => ({
          state: 'update-available', installableVersion: fake, packageVersion: `${fake}-1`,
        });
        services.fetch = async (url, settings) => {
          if (url.includes(`/v${fake}/`)) {
            calls.push(url);
            throw Object.assign(new Error('Release source returned HTTP 404'), { status: 404 });
          }
          return fetch(url, settings);
        };
      });

      it('should install the newest verified GitHub release at once on manual upgrade', async () => {
        const result = await install();
        assert.equal(result.outcome, 'upgraded');
        assert.equal(result.version, next);
        assert.match(result.message, new RegExp(`apt offered Dashmate ${fake}.*HTTP 404`));
        assert.ok(calls.includes(githubDeb(next)));
        assert.ok(calls.includes('pin check'));
      });

      it('should soak and then install the newest verified GitHub release without the apt freshness wait', async () => {
        const first = await install(timer());
        assert.equal(first.outcome, 'soaking');
        assert.match(first.message, new RegExp(`apt offered Dashmate ${fake}`));
        assert.equal(backoff(), undefined);
        age(7);
        const result = await install(timer());
        assert.equal(result.outcome, 'upgraded');
        assert.equal(result.version, next);
        assert.ok(calls.includes(githubDeb(next)));
        assert.equal(backoff(), undefined);
      });
    });

    [
      ['a SHA-256 mismatch', (settings) => {
        fs.writeFileSync(settings.destination, 'poisoned', { flag: 'wx' });
        return 'b'.repeat(64);
      }, /SHA-256 differs/],
      ['an HTTP 503', () => {
        throw Object.assign(new Error('Release source returned HTTP 503'), { status: 503, nextAttempt: Date.now() + 86400000 });
      }, /HTTP 503/],
    ].forEach(([name, failure, cause]) => {
      it(`should retry the signed package from GitHub after ${name} from the apt pool without backing off`, async () => {
        failPool(failure);
        assert.equal((await install(timer())).outcome, 'soaking');
        age(7);
        const result = await install(timer());
        assert.equal(result.outcome, 'upgraded');
        assert.match(result.message, /apt pool/);
        assert.match(result.message, cause);
        const poolIndex = calls.findIndex((call) => call.startsWith(pool));
        assert.ok(poolIndex >= 0 && calls.indexOf(githubDeb(next)) > poolIndex);
        assert.ok(!calls.includes('pin check'));
        assert.equal(backoff(), undefined);
      });
    });

    it('should retry the signed package from GitHub when the apt pool package has other control fields', async () => {
      const { run } = services;
      let fields = 0;
      services.run = async (bin, args) => {
        if (args[0] === '--field' && args.length === 5) {
          fields += 1;
          if (fields === 1) { return `Package: dashmate\nArchitecture: arm64\nVersion: ${packageVersion}\n`; }
        }
        return run(bin, args);
      };
      const result = await install();
      assert.equal(result.outcome, 'upgraded');
      assert.match(result.message, /control fields/);
      assert.ok(calls.includes(githubDeb(next)));
    });

    it('should abort a slow apt pool download within its budget and finish from GitHub', async () => {
      const deadline = Date.now() + 90000;
      let budget;
      failPool((settings) => {
        budget = settings.timeout;
        fs.writeFileSync(settings.destination, 'partial', { flag: 'wx' });
        throw Object.assign(new Error('Release source timed out'), { nextAttempt: Date.now() + 300000 });
      });
      assert.equal((await install(timer({ deadline }))).outcome, 'soaking');
      age(7);
      const result = await install(timer({ deadline }));
      assert.equal(result.outcome, 'upgraded');
      assert.ok(budget > 0 && budget <= 30000, `pool budget ${budget}`);
      assert.match(result.message, /timed out/);
      assert.equal(backoff(), undefined);
      budget = undefined;
      state = `install ok installed\t${current}\tamd64\n`;
      await install();
      assert.equal(budget, 180000);
    });

    it('should report both causes and back off only for GitHub when the pool and GitHub both fail', async () => {
      const { fetch } = services;
      services.fetch = async (url, settings) => {
        if (url.startsWith(pool)) {
          calls.push(url);
          fs.writeFileSync(settings.destination, 'poisoned', { flag: 'wx' });
          return 'c'.repeat(64);
        }
        if (url.endsWith('.deb')) {
          calls.push(url);
          throw Object.assign(new Error('Release source returned HTTP 502'), { status: 502, nextAttempt: Date.now() + 600000 });
        }
        return fetch(url, settings);
      };
      assert.equal((await install(timer())).outcome, 'soaking');
      age(7);
      await assert.rejects(install(timer()), (error) => {
        assert.match(error.message, /SHA-256 differs/);
        assert.match(error.message, /HTTP 502/);
        return true;
      });
      assert.ok(backoff() > Date.now());
      assert.ok(!calls.includes('apt install'));
    });

    it('should report a GitHub connection reset after a pool failure without rediscovering or backing off', async () => {
      const { fetch } = services;
      services.fetch = async (url, settings) => {
        if (url.startsWith(pool)) {
          calls.push(url);
          throw Object.assign(new Error('Release source returned HTTP 503'), { status: 503, nextAttempt: Date.now() + 600000 });
        }
        if (url.endsWith('.deb')) {
          calls.push(url);
          fs.writeFileSync(settings.destination, 'partial', { flag: 'wx' });
          throw Object.assign(new Error('read ECONNRESET'), { code: 'ECONNRESET' });
        }
        return fetch(url, settings);
      };
      assert.equal((await install(timer())).outcome, 'soaking');
      age(7);
      await assert.rejects(install(timer()), (error) => {
        assert.doesNotMatch(error.message, /No package matches/);
        assert.match(error.message, /HTTP 503/);
        assert.match(error.message, /ECONNRESET/);
        assert.ok(!error.aptUnusable);
        return true;
      });
      assert.equal(calls.filter((call) => call === githubDeb(next)).length, 1);
      assert.ok(!calls.includes('pin check'));
      assert.ok(!calls.includes('apt install'));
      assert.equal(backoff(), undefined);
    });

    it('should install a newer verified GitHub release at once when a replayed apt index offers nothing', async () => {
      services.resolve = async () => ({ state: 'up-to-date' });
      const result = await install();
      assert.equal(result.outcome, 'upgraded');
      assert.equal(result.version, next);
      assert.ok(calls.includes(githubDeb(next)));
      assert.ok(calls.includes('pin check'));
    });

    it('should keep the apt freshness window for the timer when a replayed apt index offers nothing', async () => {
      services.resolve = async () => ({ state: 'up-to-date' });
      assert.equal((await install(timer())).outcome, 'soaking');
      const seen = Object.values(JSON.parse(fs.readFileSync(observations())).approvals);
      assert.deepEqual(seen.map((observation) => observation.version), [next]);
      age(47);
      assert.equal((await install(timer())).outcome, 'soaking');
      age(2);
      assert.equal((await install(timer())).outcome, 'upgraded');
    });

    it('should install the apt package from the pool without downloading it from GitHub', async () => {
      const result = await install();
      assert.equal(result.outcome, 'upgraded');
      assert.equal(result.message, undefined);
      assert.ok(calls.some((call) => call.startsWith(pool) && call.endsWith('.deb')));
      assert.ok(!calls.some((call) => call.startsWith('https://github.com') && call.endsWith('.deb')));
    });

    it('should install a verified apt candidate while the GitHub release feed is failing', async () => {
      const { fetch } = services;
      services.fetch = async (url, settings) => {
        if (url.endsWith('/releases.atom')) {
          calls.push(url);
          throw Object.assign(new Error('Release source returned HTTP 503'), { status: 503, nextAttempt: Date.now() + 600000 });
        }
        return fetch(url, settings);
      };
      const first = await install(timer());
      assert.equal(first.outcome, 'soaking');
      assert.match(first.message, /Could not check GitHub releases: Release source returned HTTP 503/);
      age(7);
      const result = await install(timer());
      assert.equal(result.outcome, 'upgraded');
      assert.match(result.message, /Could not check GitHub releases: Release source returned HTTP 503/);
      assert.equal(backoff(), undefined);
      assert.ok(calls.some((call) => call.startsWith(pool)));
    });

    describe('with an automatic update deadline', () => {
      const poolFails = () => {
        throw Object.assign(new Error('Release source returned HTTP 503'), { status: 503, nextAttempt: Date.now() + 600000 });
      };
      let githubTimeouts;
      beforeEach(() => {
        githubTimeouts = [];
        const { fetch } = services;
        services.fetch = async (url, settings = {}) => {
          if (url.startsWith('https://github.com') && url.endsWith('.deb')) { githubTimeouts.push(settings.timeout); }
          return fetch(url, settings);
        };
      });

      it('should bound the GitHub retry by the time left in the tick', async () => {
        failPool(poolFails);
        assert.equal((await install(timer({ deadline: Date.now() + 5000 }))).outcome, 'soaking');
        age(7);
        assert.equal((await install(timer({ deadline: Date.now() + 5000 }))).outcome, 'upgraded');
        assert.equal(githubTimeouts.length, 1);
        assert.ok(githubTimeouts[0] > 0 && githubTimeouts[0] <= 5000, `GitHub timeout ${githubTimeouts[0]}`);
      });

      it('should bound a directly discovered GitHub package by the time left in the tick', async () => {
        refresh = false;
        services.resolve = async () => ({ state: 'up-to-date' });
        assert.equal((await install(timer({ deadline: Date.now() + 5000 }))).outcome, 'soaking');
        age(7);
        assert.equal((await install(timer({ deadline: Date.now() + 5000 }))).outcome, 'upgraded');
        assert.ok(githubTimeouts[0] > 0 && githubTimeouts[0] <= 5000, `GitHub timeout ${githubTimeouts[0]}`);
      });

      it('should defer instead of retrying GitHub when the pool used up the tick', async () => {
        const options = timer({ deadline: Date.now() + 60000 });
        assert.equal((await install(options)).outcome, 'soaking');
        age(7);
        failPool(() => {
          options.deadline = Date.now() - 1;
          return poolFails();
        });
        const result = await install(options);
        assert.equal(result.outcome, 'deferred');
        assert.match(result.message, /ran out of time/);
        assert.deepEqual(githubTimeouts, []);
        assert.ok(!calls.includes('apt install'));
        assert.equal(backoff(), undefined);
      });

      it('should defer before downloading from the pool when the tick has already expired', async () => {
        assert.equal((await install(timer({ deadline: Date.now() + 60000 }))).outcome, 'soaking');
        age(7);
        const result = await install(timer({ deadline: Date.now() - 1 }));
        assert.equal(result.outcome, 'deferred');
        assert.ok(!calls.some((call) => call.endsWith('.deb')));
        assert.equal(backoff(), undefined);
      });

      it('should keep the default GitHub retry timeout on a manual upgrade', async () => {
        failPool(poolFails);
        assert.equal((await install()).outcome, 'upgraded');
        assert.deepEqual(githubTimeouts, [undefined]);
      });
    });

    it('should install the apt candidate when a custom pin refuses a newer GitHub release', async () => {
      const newer = semver.inc(next, 'patch');
      const { fetch } = services;
      services.fetch = (url, settings) => {
        if (url.endsWith('releases.atom')) {
          return Buffer.from(`<link href="https://github.com/dashpay/platform/releases/tag/v${newer}"/>`);
        }
        if (url.includes(`/v${newer}/SHA256SUMS`)) { return manifestFor(newer, `dashmate_${newer}-1_amd64.deb`); }
        return fetch(url, settings);
      };
      let guarded = 0;
      services.fallbackGuard = async () => {
        guarded += 1;
        throw Object.assign(new Error('Custom apt pin policy prevents GitHub fallback.'), { outcome: 'deferred' });
      };
      const result = await install();
      assert.equal(result.outcome, 'upgraded');
      assert.equal(result.version, next);
      assert.equal(guarded, 1);
      assert.ok(calls.some((call) => call.startsWith(pool)));
      assert.ok(!calls.some((call) => call.includes(`/v${newer}/`) && call.endsWith('.deb')));
    });

    it('should defer instead of using GitHub when apt is unusable and a custom pin refuses GitHub', async () => {
      const fake = `${semver.major(next)}.${semver.minor(next)}.999`;
      services.resolve = async () => ({ state: 'update-available', installableVersion: fake, packageVersion: `${fake}-1` });
      const { fetch } = services;
      services.fetch = async (url, settings) => {
        if (url.includes(`/v${fake}/`)) { throw Object.assign(new Error('Release source returned HTTP 404'), { status: 404 }); }
        return fetch(url, settings);
      };
      let guarded = 0;
      services.fallbackGuard = async () => {
        guarded += 1;
        throw Object.assign(new Error('Custom apt pin policy prevents GitHub fallback.'), { outcome: 'deferred' });
      };
      await assert.rejects(install(), (error) => {
        assert.equal(packageFailure(error).outcome, 'deferred');
        assert.match(error.message, new RegExp(`apt offered Dashmate ${fake}`));
        assert.match(error.message, /Custom apt pin/);
        return true;
      });
      assert.equal(guarded, 1);
      assert.ok(!calls.some((call) => call.endsWith('.deb')));
    });

    describe('when apt relabels a signed release with an epoch', () => {
      beforeEach(() => {
        services.resolve = async () => ({ state: 'update-available', installableVersion: next, packageVersion: `1:${next}-1` });
      });

      it('should install the signed GitHub package on manual upgrade', async () => {
        const result = await install();
        assert.equal(result.outcome, 'upgraded');
        assert.equal(result.version, next);
        assert.match(result.message, new RegExp(`apt offered Dashmate ${next} \\(package 1:${next}-1\\)`));
        assert.doesNotMatch(result.message, /GitHub also failed|GitHub is unavailable/);
        assert.ok(calls.includes('pin check'));
        assert.equal(calls.filter((call) => call === githubDeb(next)).length, 2);
      });

      it('should soak and then install the signed GitHub package on the timer without backing off', async () => {
        assert.equal((await install(timer())).outcome, 'soaking');
        age(7);
        calls.length = 0;
        const result = await install(timer());
        assert.equal(calls.filter((url) => url.endsWith('/SHA256SUMS')).length, 1);
        assert.equal(result.outcome, 'upgraded');
        assert.equal(result.version, next);
        assert.ok(calls.includes('pin check'));
        assert.equal(backoff(), undefined);
      });
    });

    describe('when a newer GitHub release is temporarily unavailable above a verified apt candidate', () => {
      let newer;
      beforeEach(() => {
        newer = semver.inc(next, 'patch');
        const { fetch } = services;
        services.fetch = async (url, settings) => {
          if (url.endsWith('releases.atom')) {
            return Buffer.from([newer, next].map((v) => `<link href="https://github.com/dashpay/platform/releases/tag/v${v}"/>`).join(''));
          }
          if (url.includes(`/v${newer}/`)) {
            calls.push(url);
            throw Object.assign(new Error('Release source returned HTTP 503'), { status: 503, nextAttempt: Date.now() + 600000 });
          }
          return fetch(url, settings);
        };
      });

      it('should install the verified apt candidate on manual upgrade with a warning', async () => {
        const result = await install();
        assert.equal(result.outcome, 'upgraded');
        assert.equal(result.version, next);
        assert.match(result.message, new RegExp(`${newer}.*HTTP 503`));
        assert.ok(calls.some((call) => call.startsWith(pool)));
      });

      it('should install the verified apt candidate on the timer without backing off', async () => {
        const first = await install(timer());
        assert.equal(first.outcome, 'soaking');
        assert.match(first.message, /HTTP 503/);
        assert.equal(backoff(), undefined);
        age(7);
        const result = await install(timer());
        assert.equal(result.outcome, 'upgraded');
        assert.equal(result.version, next);
        assert.equal(backoff(), undefined);
      });
    });

    it('should fail an explicit upgrade when apt offers nothing and the release feed is failing', async () => {
      services.resolve = async () => ({ state: 'up-to-date' });
      const { fetch } = services;
      services.fetch = async (url, settings) => {
        if (url.endsWith('/releases.atom')) {
          throw Object.assign(new Error('Release source returned HTTP 503'), { status: 503, nextAttempt: Date.now() + 600000 });
        }
        return fetch(url, settings);
      };
      await assert.rejects(install(), (error) => {
        assert.match(error.message, /HTTP 503/);
        assert.equal(packageFailure(error).outcome, 'unknown');
        assert.equal(packageFailure(error).packageState, 'unchanged');
        return true;
      });
      assert.ok(!fs.existsSync(observations()) || backoff() === undefined);
    });

    it('should retry a package rebuild from GitHub when the apt pool fails', async () => {
      version = dashmateVersion;
      packageVersion = `${dashmateVersion}-2`;
      services.resolve = async () => ({
        state: 'update-available', reason: 'package-rebuild-available', installableVersion: version, packageVersion,
      });
      failPool(() => { throw Object.assign(new Error('Release source returned HTTP 503'), { status: 503, nextAttempt: Date.now() + 600000 }); });
      const result = await install();
      assert.equal(result.outcome, 'upgraded');
      assert.ok(calls.includes(
        `https://github.com/dashpay/platform/releases/download/v${version}/dashmate_${version}-2_amd64.deb`,
      ));
    });

    it('should retry an exact prerelease from GitHub when the apt pool fails', async () => {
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
      failPool((settings) => {
        fs.writeFileSync(settings.destination, 'poisoned', { flag: 'wx' });
        return 'd'.repeat(64);
      });
      const result = await install({ ...manual, prerelease: version });
      assert.equal(result.version, version);
      assert.ok(calls.includes(
        'https://github.com/dashpay/platform/releases/download/v5.3.0-rc.2/dashmate_5.3.0.rc.2-1_amd64.deb',
      ));
      assert.ok(!calls.includes('pin check'));
    });
  });

  describe('evidence staged for the apt hook', () => {
    const alice = { id: 'alice', openpgp: ['A'.repeat(40)], slhDsaSha2128s: ['a'.repeat(64)] };
    const layout = () => path.join(directory, 'evidence', 'v1');
    const mode = (file) => fs.statSync(file).mode % 0o1000;
    let atInstall;

    beforeEach(() => {
      services.signers = [alice, { id: 'b' }];
      const { fetch, run } = services;
      services.fetch = async (url, settings) => {
        if (url.includes('/SHA256SUMS.b.')) { throw Object.assign(new Error('missing'), { status: 404 }); }
        if (url.endsWith('/SHA256SUMS.alice.asc')) { return Buffer.from('alice openpgp'); }
        if (url.endsWith('/SHA256SUMS.alice.slhdsa')) {
          throw Object.assign(new Error('Release source returned HTTP 404'), { status: 404 });
        }
        return fetch(url, settings);
      };
      atInstall = async () => {};
      services.run = async (bin, args) => {
        if (args[0] === 'install') { await atInstall(args); }
        return run(bin, args);
      };
    });

    it('should publish the verified evidence by package digest while apt runs and remove it afterwards', async () => {
      atInstall = async () => {
        assert.deepEqual(fs.readdirSync(layout()), [digest]);
        const staged = path.join(layout(), digest);
        for (const part of [path.join(directory, 'evidence'), layout(), staged]) { assert.equal(mode(part), 0o700); }
        assert.deepEqual(fs.readdirSync(staged).sort(), ['SHA256SUMS', 'SHA256SUMS.alice.asc']);
        assert.equal(fs.readFileSync(path.join(staged, 'SHA256SUMS'), 'utf8'), manifestFor(version, `dashmate_${packageVersion}_amd64.deb`).toString());
        assert.equal(fs.readFileSync(path.join(staged, 'SHA256SUMS.alice.asc'), 'utf8'), 'alice openpgp');
        for (const file of fs.readdirSync(staged)) { assert.equal(mode(path.join(staged, file)), 0o600); }
        calls.push('evidence staged');
      };
      assert.equal((await install()).outcome, 'upgraded');
      assert.ok(calls.includes('evidence staged'));
      assert.deepEqual(fs.readdirSync(layout()), []);
    });

    it('should let the apt hook verify the package from the staged evidence without the network', async () => {
      atInstall = async (args) => {
        const deb = args.at(-1);
        const hookRun = async (bin, hookArgs) => {
          if (hookArgs[0] === '--print-architecture') { return 'amd64\n'; }
          assert.deepEqual(hookArgs, ['--field', deb, 'Package', 'Architecture', 'Version']);
          return `Package: dashmate\nArchitecture: amd64\nVersion: ${packageVersion}\n`;
        };
        const checked = await verifyAptInstall(Buffer.from(`dashmate ${current} amd64 none < ${packageVersion} amd64 none ${deb}\n`), {
          run: hookRun,
          fetch: async () => { throw new Error('offline'); },
          verify: (manifest, signatures) => {
            assert.equal(signatures.get('alice').asc.toString(), 'alice openpgp');
            return { files: parseManifest(manifest) };
          },
          signers: [alice],
          stateDir: directory,
          base: directory,
          uid: process.getuid(),
          currentUid: process.getuid(),
        });
        assert.equal(checked.hash, digest);
        calls.push('hook passed');
      };
      assert.equal((await install()).outcome, 'upgraded');
      assert.ok(calls.includes('hook passed'));
    });

    it('should remove the staged evidence when apt fails', async () => {
      atInstall = async () => {
        assert.deepEqual(fs.readdirSync(layout()), [digest]);
        throw new Error('Failure running script /usr/lib/dashmate/apt-hook');
      };
      await assert.rejects(install(), /apt-hook/);
      assert.deepEqual(fs.readdirSync(layout()), []);
    });

    it('should release leases and skip apt if the lease is lost while writing the receipt', async () => {
      const receipt = path.join(directory, 'package-install.json');
      const approve = {
        mode: 'unattended',
        policy,
        deadline: Date.now() + 30000,
        assertLock() {},
        authorize: async () => ({
          assertHeld() {
            if (fs.existsSync(receipt)) { throw Object.assign(new Error('lease lost'), { outcome: 'deferred' }); }
          },
          release: () => calls.push('leases released'),
        }),
      };
      assert.equal((await install(approve)).outcome, 'soaking');
      const observations = path.join(directory, 'releases.json');
      const history = JSON.parse(fs.readFileSync(observations));
      Object.values(history.approvals)[0].since -= 7 * 3600000;
      fs.writeFileSync(observations, JSON.stringify(history));
      await assert.rejects(install(approve), (error) => packageFailure(error).outcome === 'deferred');
      assert.ok(!calls.includes('apt install'));
      assert.ok(!fs.existsSync(receipt));
      assert.equal(calls.filter((call) => call === 'leases released').length, 1);
    });

    it('should defer without starting apt when staging the evidence uses up the tick', async () => {
      const approve = {
        mode: 'unattended',
        policy,
        deadline: Date.now() + 30000,
        assertLock() {},
        authorize: async () => ({ assertHeld() {}, release: () => calls.push('leases released') }),
      };
      assert.equal((await install(approve)).outcome, 'soaking');
      const observations = path.join(directory, 'releases.json');
      const history = JSON.parse(fs.readFileSync(observations));
      Object.values(history.approvals)[0].since -= 7 * 3600000;
      fs.writeFileSync(observations, JSON.stringify(history));
      const { renameSync } = fs;
      fs.renameSync = (from, to) => {
        renameSync(from, to);
        if (to === path.join(layout(), digest)) {
          approve.deadline = Date.now() - 1;
          calls.push('evidence published');
        }
      };
      let result;
      try {
        result = await install(approve);
      } finally {
        fs.renameSync = renameSync;
      }
      assert.equal(result.outcome, 'deferred');
      assert.match(result.message, /ran out of time before package installation/);
      assert.ok(calls.includes('evidence published'));
      assert.ok(!calls.includes('apt install'));
      assert.deepEqual(fs.readdirSync(layout()), []);
      assert.ok(!fs.existsSync(path.join(directory, 'package-install.json')));
      assert.equal(calls.filter((call) => call === 'leases released').length, 1);
    });

    describe('when removing the staged evidence fails', () => {
      const { rmSync } = fs;
      beforeEach(() => {
        fs.rmSync = (target, settings) => {
          // only the removal of evidence already published, not the clearing before publishing
          if (target === path.join(layout(), digest) && fs.existsSync(target)) {
            throw Object.assign(new Error(`EBUSY: resource busy, rmdir '${target}'`), { code: 'EBUSY' });
          }
          return rmSync(target, settings);
        };
      });
      afterEach(() => { fs.rmSync = rmSync; });

      it('should still report the upgrade, with a warning', async () => {
        const result = await install();
        assert.equal(result.outcome, 'upgraded');
        assert.match(result.message, /Could not remove the evidence staged for the apt hook .*EBUSY/);
      });

      it('should keep the apt failure and what dpkg reports after it', async () => {
        services.transaction = async (bin, args, { onSpawn }) => {
          if (args[0] === '--audit') { return { exitCode: 0, stdout: '', stderr: '' }; }
          onSpawn();
          state = `install ok installed\t${packageVersion}\tamd64\n`;
          return { exitCode: 100, stdout: '', stderr: 'E: Sub-process /usr/bin/dpkg returned an error code (1)' };
        };
        await assert.rejects(install(), (error) => {
          assert.match(error.message, /apt-get failed\. E: Sub-process/);
          assert.doesNotMatch(error.message, /EBUSY/);
          assert.equal(packageFailure(error).packageState, 'uncertain');
          return true;
        });
      });

      it('should release the leases when apt never started', async () => {
        const approve = {
          mode: 'unattended',
          policy,
          deadline: Date.now() + 30000,
          assertLock() {},
          authorize: async () => ({ assertHeld() {}, release: () => calls.push('leases released') }),
        };
        assert.equal((await install(approve)).outcome, 'soaking');
        const observations = path.join(directory, 'releases.json');
        const history = JSON.parse(fs.readFileSync(observations));
        Object.values(history.approvals)[0].since -= 7 * 3600000;
        fs.writeFileSync(observations, JSON.stringify(history));
        services.transaction = async (bin, args) => {
          if (args[0] === '--audit') { return { exitCode: 0, stdout: '', stderr: '' }; }
          throw new Error('could not start apt-get');
        };
        await assert.rejects(install(approve), /could not start apt-get/);
        assert.equal(calls.filter((call) => call === 'leases released').length, 1);
      });
    });

    it('should remove the published evidence when syncing its directory fails after the rename', () => {
      const root = path.join(directory, 'evidence');
      const { renameSync, fsyncSync } = fs;
      let renamed = false;
      fs.renameSync = (...args) => {
        renameSync(...args);
        renamed = true;
      };
      fs.fsyncSync = (fd) => {
        if (renamed) { throw Object.assign(new Error('EIO: i/o error, fsync'), { code: 'EIO' }); }
        return fsyncSync(fd);
      };
      try {
        assert.throws(() => publishEvidence(root, digest, { manifest: Buffer.from('manifest'), signatures: new Map() }), /EIO/);
      } finally {
        fs.renameSync = renameSync;
        fs.fsyncSync = fsyncSync;
      }
      assert.ok(renamed);
      assert.deepEqual(fs.readdirSync(path.join(root, 'v1')), []);
    });

    it('should report the original failure when removing the published evidence also fails', () => {
      const root = path.join(directory, 'evidence');
      const { renameSync, fsyncSync, rmSync } = fs;
      let renamed = false;
      fs.renameSync = (...args) => {
        renameSync(...args);
        renamed = true;
      };
      fs.fsyncSync = (fd) => {
        if (renamed) { throw Object.assign(new Error('EIO: i/o error, fsync'), { code: 'EIO' }); }
        return fsyncSync(fd);
      };
      fs.rmSync = (target, settings) => {
        if (renamed) { throw Object.assign(new Error('EBUSY: resource busy'), { code: 'EBUSY' }); }
        return rmSync(target, settings);
      };
      try {
        assert.throws(() => publishEvidence(root, digest, { manifest: Buffer.from('manifest'), signatures: new Map() }), /EIO/);
      } finally {
        fs.renameSync = renameSync;
        fs.fsyncSync = fsyncSync;
        fs.rmSync = rmSync;
      }
    });

    it('should purge what a crashed run left before its entry point stages new evidence', async () => {
      const leftovers = [
        path.join(layout(), '.new-crashed'),
        path.join(layout(), 'f'.repeat(64)),
        path.join(directory, 'transaction', 'package-crashed'),
      ];
      for (const leftover of leftovers) { fs.mkdirSync(leftover, { recursive: true, mode: 0o700 }); }
      fs.writeFileSync(path.join(leftovers[1], 'SHA256SUMS'), 'stale\n', { mode: 0o600 });
      atInstall = async () => {
        assert.deepEqual(fs.readdirSync(layout()), [digest]);
        assert.equal(fs.readdirSync(path.join(directory, 'transaction')).length, 1);
        calls.push('purged before staging');
      };
      const result = await installVerifiedPackage(manual, { ...services, stateDir: directory, uid: process.getuid() });
      assert.equal(result.outcome, 'upgraded');
      assert.ok(calls.includes('purged before staging'));
      assert.deepEqual(fs.readdirSync(layout()), []);
      assert.deepEqual(fs.readdirSync(path.join(directory, 'transaction')), []);
    });

    it('should empty what a crashed run left, including unfinished evidence', () => {
      const evidence = path.join(directory, 'evidence');
      fs.mkdirSync(path.join(evidence, 'v1', '.new-abc'), { recursive: true, mode: 0o700 });
      fs.mkdirSync(path.join(evidence, 'v1', digest), { mode: 0o700 });
      fs.chmodSync(evidence, 0o700);
      emptyPrivateDirectory(evidence, process.getuid());
      assert.deepEqual(fs.readdirSync(evidence), []);
      fs.chmodSync(evidence, 0o755);
      assert.throws(() => emptyPrivateDirectory(evidence, process.getuid()), /Unsafe/);
    });
  });
});
