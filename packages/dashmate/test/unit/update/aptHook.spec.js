import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { PassThrough } from 'node:stream';
import verifyRelease from '../../../src/update/release/verifyRelease.js';
import {
  parseHookInput, refusalLine, runAptVerify, verifyAptInstall,
} from '../../../src/update/release/aptHook.js';

const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');
const GITHUB = 'https://github.com/dashpay/platform/releases/download';
const signers = [
  { id: 'alice', openpgp: ['A'.repeat(40)], slhDsaSha2128s: ['a'.repeat(64)] },
  { id: 'bob', openpgp: ['B'.repeat(40)], slhDsaSha2128s: ['b'.repeat(64)] },
];
// The real threshold check over signature checks that accept the bytes `good`.
const verify = (manifest, signatures, options) => verifyRelease(manifest, signatures, {
  ...options,
  openpgp: (signer, asc) => asc.toString() === 'good',
  slhDsa: (signer, signature) => signature.toString() === 'good',
});
const notFound = () => Object.assign(new Error('Release source returned HTTP 404'), { status: 404 });

describe('apt hook verifier', () => {
  let base;
  let stateDir;
  let archives;
  let deb;
  let bytes;
  let calls;
  let assets;
  let fields;
  let services;

  const line = (version = '5.2.1-1', file = deb, direction = '<', old = '5.2.0-1 amd64 none') => (
    `dashmate ${old} ${direction} ${version} amd64 none ${file}`);
  const input = (...lines) => Buffer.from(lines.map((entry) => `${entry}\n`).join(''));
  const release = (version, files, signed = { alice: ['good', 'good'], bob: ['good', 'good'] }) => {
    for (const url of Object.keys(assets)) {
      if (url.startsWith(`${GITHUB}/v${version}/`)) { delete assets[url]; }
    }
    const manifest = Object.entries(files).sort(([a], [b]) => (a < b ? -1 : 1))
      .map(([name, hash]) => `${hash}  ${name}\n`).join('');
    assets[`${GITHUB}/v${version}/SHA256SUMS`] = Buffer.from(manifest);
    for (const [id, [asc, slhdsa]] of Object.entries(signed)) {
      if (asc) { assets[`${GITHUB}/v${version}/SHA256SUMS.${id}.asc`] = Buffer.from(asc); }
      if (slhdsa) { assets[`${GITHUB}/v${version}/SHA256SUMS.${id}.slhdsa`] = Buffer.from(slhdsa); }
    }
    return Buffer.from(manifest);
  };
  const check = (data) => verifyAptInstall(data, services);
  const HOLD = 'run sudo apt-mark hold dashmate, retry, then run sudo apt-mark unhold dashmate';
  const refused = (data, pattern) => assert.rejects(check(data), (error) => {
    assert.ok(error.refusal, error.stack);
    const message = refusalLine(error);
    // a temporary path may hold regular expression metacharacters, so a function checks it literally
    if (typeof pattern === 'function') { pattern(message); } else { assert.match(message, pattern); }
    assert.doesNotMatch(message, /\n/);
    // every refusal stops the whole apt run, so it names the way past it exactly once
    assert.ok(message.endsWith(`${HOLD}.`), message);
    assert.equal(message.split('apt-mark hold dashmate').length, 2, message);
    return true;
  });
  const parsed = () => calls.filter(([bin]) => bin === '/usr/bin/dpkg-deb');

  beforeEach(() => {
    base = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'apt-hook-')));
    stateDir = path.join(base, 'state');
    fs.mkdirSync(stateDir, { mode: 0o700 });
    archives = path.join(base, 'archives');
    fs.mkdirSync(archives, { mode: 0o755 });
    fs.chmodSync(archives, 0o755);
    bytes = Buffer.from('genuine dashmate 5.2.1');
    deb = path.join(archives, 'dashmate_5.2.1-1_amd64.deb');
    fs.writeFileSync(deb, bytes, { mode: 0o644 });
    fs.chmodSync(deb, 0o644);
    calls = [];
    assets = {};
    fields = 'Package: dashmate\nVersion: 5.2.1-1\nArchitecture: amd64\n';
    release('5.2.1', { 'dashmate_5.2.1-1_amd64.deb': sha256(bytes), 'dashmate_5.2.1-1_arm64.deb': 'f'.repeat(64) });
    services = {
      base,
      stateDir,
      uid: process.getuid(),
      currentUid: process.getuid(),
      signers,
      verify: (...args) => {
        calls.push(['verify']);
        return verify(...args);
      },
      fetch: async (url, options) => {
        calls.push(['fetch', url, options]);
        if (!assets[url]) { throw notFound(); }
        return assets[url];
      },
      run: async (bin, args) => {
        calls.push([bin, ...args]);
        if (args[0] === '--print-architecture') { return 'amd64\n'; }
        assert.deepEqual(args, ['--field', deb, 'Package', 'Architecture', 'Version']);
        return fields;
      },
    };
  });
  afterEach(() => fs.rmSync(base, { recursive: true, force: true }));

  it('should accept a package that two maintainers signed, and read its control fields only afterwards', async () => {
    const result = await check(input(line()));
    assert.deepEqual(result, { version: '5.2.1-1', hash: sha256(bytes) });
    const order = calls.map(([kind]) => kind);
    assert.ok(order.lastIndexOf('verify') < order.indexOf('/usr/bin/dpkg-deb'));
    assert.equal(parsed().length, 1);
    assert.ok(calls.filter(([kind]) => kind === 'fetch').every(([, , options]) => options.timeout <= 60000));
    assert.ok(!fs.existsSync(path.join(stateDir, 'hook')), 'the private directory is removed');
  });

  it('should accept a first install, a reinstall, and configure and remove lines beside the unpack', async () => {
    await check(input(line('5.2.1-1', deb, '<', '- - none')));
    await check(input(line('5.2.1-1', deb, '=', '5.2.1-1 amd64 none')));
    await check(input(
      'dashmate 5.2.0-1 amd64 none < 5.2.1-1 amd64 none **CONFIGURE**',
      line(),
      'dashmate 5.2.0-1 amd64 none > - - none **REMOVE**',
    ));
  });

  it('should refuse a tampered package before dpkg-deb reads it', async () => {
    fs.writeFileSync(deb, 'tampered dashmate 5.2.1');
    await refused(input(line()), /dashmate 5\.2\.1-1 was not installed: its SHA-256 is not in the release manifest that two maintainers signed\. Nothing was changed\. Do not install this file by other means; report it\. To install your other packages now, run sudo apt-mark hold dashmate, retry, then run sudo apt-mark unhold dashmate\.$/);
    assert.equal(parsed().length, 0);
  });

  it('should refuse an older signed package that the index announces under a newer version', async () => {
    // The file is the genuine 5.2.1 package; the index calls it 5.2.2-1.
    release('5.2.2', { 'dashmate_5.2.2-1_amd64.deb': 'e'.repeat(64) });
    await refused(input(line('5.2.2-1')), /SHA-256 is not in the release manifest/);
    // and under a version no release carries
    await refused(input(line('9.9.9-1')), /no dashmate release 9\.9\.9 with a signed manifest exists/);
    assert.equal(parsed().length, 0);
  });

  it('should refuse a manifest that verifies but does not name the announced asset', async () => {
    release('5.2.3', { 'dashmate_5.2.3-2_amd64.deb': sha256(bytes) });
    await refused(input(line('5.2.3-1')), /does not name dashmate_5\.2\.3-1_amd64\.deb/);
    assert.equal(parsed().length, 0);
  });

  it('should refuse a genuine package announced with an epoch at its control fields', async () => {
    await refused(input(line('1:5.2.1-1')), /dashmate 1:5\.2\.1-1 was not installed: its control fields do not match what apt announced \(the file says version 5\.2\.1-1\)/);
    const order = calls.map(([kind]) => kind);
    assert.ok(order.lastIndexOf('verify') < order.indexOf('/usr/bin/dpkg-deb'));
  });

  it('should refuse control fields that name another package or architecture', async () => {
    fields = 'Package: dashmate-other\nVersion: 5.2.1-1\nArchitecture: amd64\n';
    await refused(input(line()), /control fields do not match/);
    fields = 'Package: dashmate\nVersion: 5.2.1-1\nArchitecture: arm64\n';
    await refused(input(line()), /control fields do not match/);
  });

  [
    ['one signer', { alice: ['good', 'good'] }],
    ['an OpenPGP half without its SLH-DSA half', { alice: ['good', 'good'], bob: ['good', null] }],
    ['an SLH-DSA half without its OpenPGP half', { alice: ['good', 'good'], bob: [null, 'good'] }],
    ['a bad second signature', { alice: ['good', 'good'], bob: ['good', 'bad'] }],
  ].forEach(([name, signed]) => {
    it(`should refuse a manifest with ${name}`, async () => {
      release('5.2.1', { 'dashmate_5.2.1-1_amd64.deb': sha256(bytes) }, signed);
      await refused(input(line()), /two maintainers did not sign the manifest of release 5\.2\.1 \(Insufficient hybrid release signatures\)/);
      assert.equal(parsed().length, 0);
    });
  });

  it('should refuse every package when the installed policy enrolls no signers', async () => {
    services.signers = [];
    services.verify = verifyRelease;
    await refused(input(line()), /two maintainers did not sign/);
    assert.equal(parsed().length, 0);
  });

  it('should refuse unsigned dev and alpha builds without an exception', async () => {
    const dev = path.join(archives, 'dashmate_5.2.0.dev.1-1_amd64.deb');
    fs.writeFileSync(dev, bytes, { mode: 0o644 });
    fs.chmodSync(dev, 0o644);
    release('5.2.0-dev.1', { 'dashmate_5.2.0.dev.1-1_amd64.deb': sha256(bytes) }, {});
    services.run = async (bin, args) => {
      calls.push([bin, ...args]);
      return 'amd64\n';
    };
    await refused(
      input(line('5.2.0~~dev.1-1', dev, '<', '5.2.0~~dev.0-1 amd64 none')),
      /dev and alpha builds are never signed by two maintainers.*sudo dpkg --install/,
    );
    assert.equal(parsed().length, 0);
  });

  it('should refuse a downgrade before it reads the file or the network', async () => {
    await refused(input(line('5.2.1-1', deb, '>', '5.3.0-1 amd64 none')), /apt would downgrade dashmate from 5\.3\.0-1.*apt-mark hold dashmate/);
    assert.deepEqual(calls, []);
  });

  it('should refuse a package for another architecture', async () => {
    await refused(input(line().replace(' 5.2.1-1 amd64 ', ' 5.2.1-1 arm64 ')), /architecture arm64 is not this host's architecture amd64/);
    assert.equal(parsed().length, 0);
  });

  it('should refuse a version that names no dashmate release', async () => {
    await refused(input(line('5.2.1.61be67f7bf-1')), /does not name a dashmate release/);
  });

  it('should refuse unless it runs as root', async () => {
    services.currentUid = services.uid + 1;
    await refused(input(line()), /must run as root/);
  });

  describe('hook lines', () => {
    [
      ['two unpack lines', () => input(line(), line()), /more than one dashmate package/],
      // apt copies a folded Version field from a signed index verbatim into its lines
      ['a folded line after a genuine unpack', () => input(line(), ` x amd64 none ${deb}`), /malformed/],
      ['a folded line behind a configure sentinel', () => input(
        'dashmate 5.2.0-1 amd64 none < 5.9.0-1 amd64 none **CONFIGURE**',
        ` x amd64 none ${deb}`,
      ), /malformed/],
      ['a line indented with a tab', () => input(`\tx amd64 none ${deb}`), /malformed/],
      ['a tab-indented fold behind a remove sentinel', () => input(
        'dashmate 5.2.0-1 amd64 none > - - none **REMOVE**',
        `\tx amd64 none ${deb}`,
      ), /malformed/],
      ['an empty line', () => Buffer.from(`\n${line()}\n`), /malformed/],
      ['an **ERROR** action', () => input(line('5.2.1-1', '**ERROR**')), /could not name the dashmate package file/],
      ['a relative path', () => input(line('5.2.1-1', 'archives/dashmate.deb')), /not absolute/],
      ['a control character in the path', () => input(line('5.2.1-1', `${deb}\r`)), /control character/],
      ['a doubled space before the action', () => input(line('5.2.1-1', ` ${deb}`)), /not absolute/],
      ['a doubled space between fields', () => input(line().replace(' < ', '  < ')), /malformed/],
      ['a tab in a field', () => input(line().replace(' < ', ' <\t')), /malformed/],
      ['a path ending in " **REMOVE**"', () => input(line('5.2.1-1', `${deb} **REMOVE**`)), /does not exist/],
      ['no new version', () => input(`dashmate 5.2.0-1 amd64 none < - - none ${deb}`), /announced no version/],
      ['an unknown direction', () => input(line('5.2.1-1', deb, '!')), /malformed/],
      ['an unknown multi-arch type', () => input(line().replace('amd64 none /', 'amd64 any /')), /malformed/],
      ['a half-empty old triple', () => input(line('5.2.1-1', deb, '<', '- amd64 none')), /malformed/],
      ['another package', () => input(line().replace('dashmate ', 'dashmatex ')), /malformed/],
      ['too few fields', () => input('dashmate 5.2.0-1 amd64 none < 5.2.1-1'), /malformed/],
      ['input that is not UTF-8', () => Buffer.concat([input(line()), Buffer.from([0xff, 0x0a])]), /not UTF-8/],
      ['no unpack line', () => input('dashmate 5.2.0-1 amd64 none > - - none **REMOVE**'), /no dashmate package/],
    ].forEach(([name, data, pattern]) => {
      it(`should refuse ${name}`, async () => {
        await refused(data(), pattern);
        assert.equal(parsed().length, 0);
      });
    });

    it('should take a last line without a newline and a path with spaces whole', () => {
      const unpack = parseHookInput(Buffer.from(`dashmate - - none < 5.2.1-1 amd64 none /var/cache/my debs/d*.deb`));
      assert.deepEqual(unpack, {
        oldVersion: null, direction: '<', version: '5.2.1-1', arch: 'amd64', file: '/var/cache/my debs/d*.deb',
      });
    });
  });

  describe('package file', () => {
    it('should refuse a symlink to a genuine package', async () => {
      const link = path.join(archives, 'link.deb');
      fs.symlinkSync(deb, link);
      await refused(input(line('5.2.1-1', link)), (message) => {
        assert.ok(message.includes(`the path of its package file passes through the symlink ${link}. `), message);
        assert.match(message, /dashmate update --upgrade/);
      });
    });

    it('should refuse a symlinked directory above the package and name it', async () => {
      const linked = path.join(base, 'linked');
      fs.symlinkSync(archives, linked);
      await refused(input(line('5.2.1-1', path.join(linked, path.basename(deb)))), (message) => {
        assert.ok(message.includes(`passes through the symlink ${linked}. `), message);
      });
      assert.equal(calls.filter(([kind]) => kind === 'fetch').length, 0);
    });

    [['world-writable', 0o777], ['group-writable', 0o775], ['sticky world-writable', 0o1777]].forEach(([name, mode]) => {
      it(`should refuse a package in a ${name} directory`, async () => {
        fs.chmodSync(archives, mode);
        await refused(input(line()), /not owned by root or can be written by other users/);
        assert.equal(calls.filter(([kind]) => kind === 'fetch').length, 0);
      });
    });

    it('should refuse a package file other users can write', async () => {
      fs.chmodSync(deb, 0o646);
      await refused(input(line()), /can be written by other users/);
      assert.equal(calls.filter(([kind]) => kind === 'fetch').length, 0);
    });

    it('should refuse a package file its group can write, even root\'s group', async () => {
      // members of root's group need not be root, and dpkg opens the file again after the hook
      fs.chmodSync(deb, 0o664);
      await refused(input(line()), /can be written by other users/);
      assert.equal(calls.filter(([kind]) => kind === 'fetch').length, 0);
    });

    it('should refuse to work in a state directory that root does not own', async () => {
      // Ownership of the package file itself needs root to set up; the Debian package test covers it.
      services.uid += 1;
      services.currentUid = services.uid;
      await assert.rejects(check(input(line())), /not a private root-owned directory/);
      assert.equal(calls.filter(([kind]) => kind === 'fetch').length, 0);
    });

    it('should refuse a missing package and a path with . or .. components', async () => {
      await refused(input(line('5.2.1-1', path.join(archives, 'missing.deb'))), /does not exist/);
      await refused(input(line('5.2.1-1', `${archives}/../archives/${path.basename(deb)}`)), /not owned by root/);
      await refused(input(line('5.2.1-1', `${archives}/./${path.basename(deb)}`)), /not owned by root/);
      await refused(input(line('5.2.1-1', `${archives}//${path.basename(deb)}`)), /not owned by root/);
    });

    it('should refuse a directory in place of the package', async () => {
      await refused(input(line('5.2.1-1', archives)), /not owned by root/);
    });
  });

  describe('fetched evidence', () => {
    it('should give up within the time budget and never read that as accepted', async () => {
      services.budget = 50;
      services.fetch = async (url, { timeout }) => {
        calls.push(['fetch', url, { timeout }]);
        assert.ok(timeout <= 50);
        await new Promise((resolve) => { setTimeout(resolve, 30); });
        return assets[url];
      };
      await refused(input(line()), /could not fetch the release signatures from GitHub \(time limit reached\).*apt-mark hold dashmate/);
      assert.equal(parsed().length, 0);
    });

    [403, 429, 503].forEach((status) => {
      it(`should report HTTP ${status} as unverifiable`, async () => {
        services.fetch = async () => {
          throw Object.assign(new Error(`Release source returned HTTP ${status}`), { status, nextAttempt: Date.now() });
        };
        await refused(input(line()), new RegExp(`could not fetch the release signatures from GitHub \\(Release source returned HTTP ${status}\\)`));
      });
    });

    it('should report a failing signature verifier as unverifiable', async () => {
      services.verify = () => { throw Object.assign(new Error('gpgv missing'), { verifierUnavailable: true }); };
      await refused(input(line()), /signature verifier failed \(gpgv missing\)/);
    });

    it('should purge a previous private directory and verify each manifest in a new one', async () => {
      fs.mkdirSync(path.join(stateDir, 'hook', 'stale'), { recursive: true });
      const directories = [];
      services.verify = (manifest, signatures, options) => {
        directories.push(options.directory);
        assert.deepEqual(fs.readdirSync(path.dirname(options.directory)).length, directories.length);
        return verify(manifest, signatures, options);
      };
      await check(input(line()));
      assert.equal(directories.length, 1);
      assert.ok(directories[0].startsWith(path.join(stateDir, 'hook', 'manifest-')));
      assert.ok(!fs.existsSync(path.join(stateDir, 'hook')));
    });

    it('should create the private state directory when it is missing and refuse an unsafe one', async () => {
      fs.rmSync(stateDir, { recursive: true });
      await check(input(line()));
      assert.equal(fs.statSync(stateDir).mode % 0o1000, 0o700);
      fs.chmodSync(stateDir, 0o755);
      await assert.rejects(check(input(line())), /not a private root-owned directory/);
    });
  });

  describe('staged evidence', () => {
    let staged;
    const stage = (layout = 'v1', name = sha256(bytes)) => {
      const directory = path.join(stateDir, 'evidence', layout, name);
      for (const part of [path.join(stateDir, 'evidence'), path.join(stateDir, 'evidence', layout), directory]) {
        fs.mkdirSync(part, { recursive: true, mode: 0o700 });
        fs.chmodSync(part, 0o700);
      }
      const write = (file, contents) => fs.writeFileSync(path.join(directory, file), contents, { mode: 0o600 });
      write('SHA256SUMS', assets[`${GITHUB}/v5.2.1/SHA256SUMS`]);
      for (const id of ['alice', 'bob']) {
        write(`SHA256SUMS.${id}.asc`, 'good');
        write(`SHA256SUMS.${id}.slhdsa`, 'good');
      }
      return directory;
    };
    const offline = () => {
      services.fetch = async (url) => {
        calls.push(['fetch', url]);
        throw Object.assign(new Error('connect ECONNREFUSED'), { code: 'ECONNREFUSED' });
      };
    };

    beforeEach(() => {
      staged = stage();
      offline();
    });

    it('should install from staged evidence without the network and verify it again', async () => {
      await check(input(line()));
      assert.equal(calls.filter(([kind]) => kind === 'fetch').length, 0);
      assert.equal(calls.filter(([kind]) => kind === 'verify').length, 1);
      assert.equal(parsed().length, 1);
      assert.ok(fs.existsSync(staged), 'the hook never removes the installer\'s evidence');
    });

    it('should not take staged evidence on trust', async () => {
      fs.writeFileSync(path.join(staged, 'SHA256SUMS.bob.slhdsa'), 'bad');
      await refused(input(line()), /two maintainers did not sign the manifest of release 5\.2\.1 \(Insufficient hybrid release signatures\); GitHub fallback failed \(could not fetch the release signatures from GitHub \(connect ECONNREFUSED\)\)/);
      assert.equal(parsed().length, 0);
    });

    [
      ['an unfinished .new- directory', () => fs.renameSync(staged, path.join(path.dirname(staged), '.new-abc'))],
      ['another layout', () => fs.renameSync(path.dirname(staged), path.join(stateDir, 'evidence', 'v2'))],
      ['a missing signer file', () => fs.rmSync(path.join(staged, 'SHA256SUMS.bob.asc'))],
      ['a missing manifest', () => fs.rmSync(path.join(staged, 'SHA256SUMS'))],
      ['a readable file', () => fs.chmodSync(path.join(staged, 'SHA256SUMS.alice.asc'), 0o644)],
      ['a readable directory', () => fs.chmodSync(staged, 0o755)],
      ['a readable layout directory', () => fs.chmodSync(path.dirname(staged), 0o711)],
      ['a symlinked file', () => {
        const file = path.join(staged, 'SHA256SUMS.alice.asc');
        fs.renameSync(file, path.join(stateDir, 'elsewhere'));
        fs.symlinkSync(path.join(stateDir, 'elsewhere'), file);
      }],
      ['a symlinked component', () => {
        const layout = path.join(stateDir, 'evidence', 'v1');
        fs.renameSync(layout, path.join(stateDir, 'real-v1'));
        fs.symlinkSync(path.join(stateDir, 'real-v1'), layout);
      }],
      ['an oversized file', () => fs.writeFileSync(path.join(staged, 'SHA256SUMS.alice.asc'), Buffer.alloc(16385))],
    ].forEach(([name, damage]) => {
      it(`should not use staged evidence with ${name}`, async () => {
        damage();
        await refused(input(line()), /could not fetch the release signatures from GitHub \(connect ECONNREFUSED\)/);
        assert.equal(calls.filter(([kind]) => kind === 'fetch').length, 1);
        assert.equal(parsed().length, 0);
      });
    });

    describe('when the staged manifest does not name the package digest', () => {
      beforeEach(() => {
        fs.writeFileSync(path.join(staged, 'SHA256SUMS'), `${'e'.repeat(64)}  dashmate_5.2.1-1_amd64.deb\n`);
      });

      it('should keep the digest refusal when GitHub cannot be reached', async () => {
        await refused(input(line()), /dashmate 5\.2\.1-1 was not installed: its SHA-256 is not in the release manifest that two maintainers signed; GitHub fallback failed \(could not fetch the release signatures from GitHub \(connect ECONNREFUSED\)\)\. Nothing was changed\. Do not install this file by other means; report it\./);
        assert.equal(calls.filter(([kind]) => kind === 'fetch').length, 1);
        assert.equal(parsed().length, 0);
      });

      it('should accept the package when the manifest on GitHub names its digest', async () => {
        services.fetch = async (url, options) => {
          calls.push(['fetch', url, options]);
          if (!assets[url]) { throw notFound(); }
          return assets[url];
        };
        assert.deepEqual(await check(input(line())), { version: '5.2.1-1', hash: sha256(bytes) });
        assert.equal(calls.filter(([kind]) => kind === 'verify').length, 2);
        assert.equal(parsed().length, 1);
      });
    });

    it('should fall back to GitHub when the staged evidence does not verify', async () => {
      fs.writeFileSync(path.join(staged, 'SHA256SUMS.bob.asc'), 'bad');
      services.fetch = async (url, options) => {
        calls.push(['fetch', url, options]);
        if (!assets[url]) { throw notFound(); }
        return assets[url];
      };
      await check(input(line()));
      assert.equal(calls.filter(([kind]) => kind === 'verify').length, 2);
    });
  });

  describe('command', () => {
    const run = async (data) => {
      const stdin = new PassThrough();
      stdin.end(data);
      let stderr = '';
      const code = await runAptVerify(stdin, { write: (text) => { stderr += text; } }, services);
      return { code, stderr };
    };

    it('should exit 0 silently for a verified package', async () => {
      assert.deepEqual(await run(input(line())), { code: 0, stderr: '' });
    });

    it('should exit 1 with one line naming the failure and the way on', async () => {
      fs.writeFileSync(deb, 'tampered');
      const { code, stderr } = await run(input(line()));
      assert.equal(code, 1);
      assert.match(stderr, /^dashmate 5\.2\.1-1 was not installed: [^\n]+\n$/);
    });

    it('should refuse input larger than any apt run needs', async () => {
      const { code, stderr } = await run(Buffer.alloc(65537, 0x61));
      assert.equal(code, 1);
      assert.match(stderr, /more hook input than any apt run needs/);
    });

    it('should report an unexpected failure as one line', async () => {
      services.run = async () => { throw new Error('dpkg\nfailed'); };
      const { code, stderr } = await run(input(line()));
      assert.equal(code, 1);
      assert.equal(stderr, "dashmate apt hook could not check dashmate: dpkg failed. Nothing was changed. See 'The apt hook' in the dashmate update guide. "
        + 'To install your other packages now, run sudo apt-mark hold dashmate, retry, then run sudo apt-mark unhold dashmate.\n');
    });
  });
});
