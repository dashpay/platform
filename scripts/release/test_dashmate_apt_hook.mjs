import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash, generateKeyPairSync, sign } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import installVerifiedPackage from '../../packages/dashmate/src/update/installVerifiedPackage.js';
import { defaultRunTransaction } from '../../packages/dashmate/src/update/upgradePackage.js';
import { RELEASE_CONTEXT } from '../../packages/dashmate/src/update/release/slhDsa.js';

// Real apt and dpkg against the shipped hook registration and front end, with the shipped
// verifier behind /usr/bin/dashmate. The fixture serves GitHub's release paths and an apt
// repository over TLS; /usr/bin/dpkg-deb records every run.
const [work, www, debs, previous, ...primaries] = process.argv.slice(2);
const arch = spawnSync('/usr/bin/dpkg', ['--print-architecture'], { encoding: 'utf8' }).stdout.trim();
const STATE = '/var/lib/dashmate-auto-update';
const STUB_LOG = '/var/tmp/dashmate-stub.log';
const STUB_BROKEN = '/var/tmp/dashmate-stub-broken';
const DPKG_DEB_LOG = '/var/tmp/dpkg-deb.log';
const CAPTURE = '/var/tmp/apt-hook-input';
const CONFIG = '/etc/apt/apt.conf.d/90dashmate-verify';
const HOOK = '/usr/lib/dashmate/apt-hook';
const HOOK_LIST = '/etc/apt/sources.list.d/hook.list';
const repo = path.join(www, 'hookrepo');
const releases = path.join(www, 'dashpay/platform/releases/download');
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');
const deb = (version) => path.join(debs, `dashmate_${version}_${arch}.deb`);
const other = (version) => path.join(debs, `dashmate-hook-other_${version}_all.deb`);
const environment = { ...process.env, DEBIAN_FRONTEND: 'noninteractive' };

function run(file, args, options = {}) {
  return spawnSync(file, args, { encoding: 'utf8', env: environment, ...options });
}

function must(file, args, options) {
  const result = run(file, args, options);
  assert.equal(result.status, 0, `${file} ${args.join(' ')}\n${result.stdout}\n${result.stderr}`);
  return result.stdout;
}

const sources = ['-o', `Dir::Etc::sourcelist=${HOOK_LIST}`, '-o', 'Dir::Etc::sourceparts=-', '-o', 'APT::Get::List-Cleanup=0'];
const apt = (...args) => run('/usr/bin/apt-get', [...sources, ...args]);
// eslint-disable-next-line no-template-curly-in-string -- dpkg-query field syntax
const installed = (name = 'dashmate') => run('/usr/bin/dpkg-query', ['-W', '-f=${Version}', name]).stdout;
const read = (file) => (fs.existsSync(file) ? fs.readFileSync(file, 'utf8').split('\n').filter(Boolean) : []);
const clearLogs = () => [STUB_LOG, DPKG_DEB_LOG, CAPTURE].forEach((file) => fs.rmSync(file, { force: true }));
const reset = () => {
  must('/usr/bin/dpkg', ['-i', previous]);
  assert.equal(installed(), '1.0.0-1');
};

// New SLH-DSA keys for the same OpenPGP primaries; the fixture verifier reads signers.json.
const keys = primaries.map(() => generateKeyPairSync('slh-dsa-sha2-128s'));
const signers = primaries.map((primary, i) => ({
  id: `signer-${i}`,
  openpgp: [primary],
  slhDsaSha2128s: [keys[i].publicKey.export({ format: 'der', type: 'spki' }).subarray(18).toString('hex')],
}));
fs.writeFileSync(path.join(work, 'signers.json'), JSON.stringify(signers));

function signRelease(directory, halves) {
  const manifestFile = path.join(directory, 'SHA256SUMS');
  const manifest = fs.readFileSync(manifestFile);
  for (const [i, signer] of signers.entries()) {
    for (const ext of ['asc', 'slhdsa']) { fs.rmSync(path.join(directory, `SHA256SUMS.${signer.id}.${ext}`), { force: true }); }
    const [openpgp, slhDsa] = halves[i] ?? [false, false];
    if (openpgp) {
      must('gpg', ['--batch', '--yes', '--local-user', primaries[i], '--digest-algo', 'SHA512', '--armor', '--detach-sign',
        '-o', path.join(directory, `SHA256SUMS.${signer.id}.asc`), manifestFile]);
    }
    if (slhDsa) {
      const signature = sign(null, manifest, { key: keys[i].privateKey, context: RELEASE_CONTEXT }).toString('base64');
      fs.writeFileSync(
        path.join(directory, `SHA256SUMS.${signer.id}.slhdsa`),
        `dashmate-sig-v1 slh-dsa-sha2-128s ${signer.slhDsaSha2128s[0]} ${signature}\n`,
      );
    }
  }
}

function publish(version, file, halves = [[true, true], [true, true]]) {
  const directory = path.join(releases, `v${version}`);
  fs.mkdirSync(directory, { recursive: true });
  fs.copyFileSync(file, path.join(directory, path.basename(file)));
  fs.writeFileSync(path.join(directory, 'SHA256SUMS'), `${sha256(fs.readFileSync(file))}  ${path.basename(file)}\n`);
  signRelease(directory, halves);
}

// The fixture archive key signs whatever index a test needs, as a stolen key would. The fixture
// server answers If-Modified-Since by mtime in whole seconds, so each index gets a later one.
let generation = Math.floor(Date.now() / 1000);
function index(entries) {
  fs.rmSync(repo, { recursive: true, force: true });
  fs.mkdirSync(repo, { recursive: true });
  const stanzas = entries.map(({ file, version }, i) => {
    const name = `${i}-${path.basename(file)}`;
    fs.copyFileSync(file, path.join(repo, name));
    const bytes = fs.readFileSync(file);
    let control = must('/usr/bin/dpkg-deb', ['--field', file]).trimEnd();
    if (version) { control = control.replace(/^Version: .*$/m, `Version: ${version}`); }
    return `${control}\nFilename: ./${name}\nSize: ${bytes.length}\nSHA256: ${sha256(bytes)}\n`;
  });
  fs.writeFileSync(path.join(repo, 'Packages'), stanzas.join('\n'));
  fs.writeFileSync(path.join(repo, 'Release'), must('apt-ftparchive', ['release', '.'], { cwd: repo }));
  must('gpg', ['--batch', '--yes', '--local-user', primaries[0], '--clearsign', '-o', 'InRelease', 'Release'], { cwd: repo });
  generation += 10;
  for (const file of fs.readdirSync(repo)) { fs.utimesSync(path.join(repo, file), generation, generation); }
  must('/usr/bin/apt-get', [...sources, 'update']);
  must('/usr/bin/apt-get', ['clean']);
  clearLogs();
}

function refused(args, pattern, { parsed = [] } = {}) {
  const before = installed();
  const otherBefore = installed('dashmate-hook-other');
  clearLogs();
  const result = apt('-y', ...args);
  assert.notEqual(result.status, 0, `${args.join(' ')}\n${result.stdout}\n${result.stderr}`);
  assert.match(result.stderr, pattern);
  assert.match(result.stderr, /Failure running script \/usr\/lib\/dashmate\/apt-hook/);
  const refusals = result.stderr.split('\n')
    .filter((line) => /^dashmate (apt hook: |apt hook refused this apt run: |.* was not installed: )/.test(line));
  assert.equal(refusals.length, 1, result.stderr);
  // A refusal by the verifier stops every package of the run, so it names the way past it once.
  if (!refusals[0].startsWith('dashmate apt hook: ')) {
    assert.match(refusals[0], /run sudo apt-mark hold dashmate, retry, then run sudo apt-mark unhold dashmate\.$/);
    assert.equal(refusals[0].split('apt-mark hold dashmate').length, 2, refusals[0]);
  }
  assert.equal(installed(), before);
  assert.equal(installed('dashmate-hook-other'), otherBefore);
  // dpkg-deb read nothing but what the list allows: nothing before the signatures and digest passed.
  const runs = read(DPKG_DEB_LOG);
  assert.equal(runs.length, parsed.length, runs.join('\n'));
  parsed.forEach((prefix, i) => assert.ok(runs[i].startsWith(prefix), runs[i]));
  return result;
}

for (const name of ['SHA256SUMS.signer-0.slhdsa', 'SHA256SUMS.signer-1.slhdsa']) {
  fs.rmSync(path.join(releases, 'v1.0.1', name));
}
signRelease(path.join(releases, 'v1.0.1'), [[true, true], [true, true]]);
publish('1.0.2', deb('1.0.2-1'));
publish('1.0.3', deb('1.0.3-1'), [[true, true]]);
publish('1.0.4', deb('1.0.4-1'), [[true, true], [true, false]]);
publish('1.0.5', deb('1.0.5-1'));

// Dashmate's own install, through its real entry point, purges what a crashed run left, stages
// its evidence, and needs no network at the dpkg boundary.
{
  reset();
  clearLogs();
  const hosts = fs.readFileSync('/etc/hosts', 'utf8');
  const offline = hosts.replace('127.0.0.1 apt.services.dash.org github.com', '127.0.0.1 apt.services.dash.org\n127.0.0.2 github.com');
  assert.notEqual(offline, hosts);
  const leftovers = [
    path.join(STATE, 'evidence', 'v1', '.new-crashed'),
    path.join(STATE, 'evidence', 'v1', 'f'.repeat(64)),
    path.join(STATE, 'transaction', 'package-crashed'),
  ];
  for (const directory of leftovers) { fs.mkdirSync(directory, { recursive: true, mode: 0o700 }); }
  fs.writeFileSync(path.join(leftovers[1], 'SHA256SUMS'), 'stale\n', { mode: 0o600 });
  const genuine = sha256(fs.readFileSync(path.join(releases, 'v1.0.1', `dashmate_1.0.1-1_${arch}.deb`)));
  let staged;
  const result = await installVerifiedPackage({ mode: 'manual', approvedMajor: 1, assertLock() {} }, {
    signers,
    transaction: async (file, args, settings) => {
      if (args[0] !== 'install') { return defaultRunTransaction(file, args, settings); }
      staged = fs.readdirSync(path.join(STATE, 'evidence', 'v1'));
      fs.writeFileSync('/etc/hosts', offline);
      try {
        return await defaultRunTransaction(file, args, settings);
      } finally {
        fs.writeFileSync('/etc/hosts', hosts);
      }
    },
  });
  assert.equal(result.outcome, 'upgraded', JSON.stringify(result));
  assert.equal(installed(), '1.0.1-1');
  assert.deepEqual(staged, [genuine]);
  assert.deepEqual(fs.readdirSync(path.join(STATE, 'evidence', 'v1')), []);
  assert.deepEqual(fs.readdirSync(path.join(STATE, 'transaction')), []);
  assert.deepEqual(read(STUB_LOG), ['apt-verify']);
  assert.ok(!fs.existsSync(path.join(STATE, 'hook')));
}

fs.writeFileSync(HOOK_LIST, `deb [signed-by=/usr/share/keyrings/dashmate-fixture.gpg] https://github.com/hookrepo ./\n`);
reset();

// The hook runs at the dpkg boundary only: never for a simulation or a download.
{
  index([{ file: deb('1.0.2-1') }]);
  must('/usr/bin/apt-get', [...sources, '--simulate', 'install', 'dashmate']);
  must('/usr/bin/apt-get', [...sources, '-y', '--download-only', 'install', 'dashmate']);
  assert.deepEqual(read(STUB_LOG), []);
  assert.equal(installed(), '1.0.0-1');
}

// Fast path: unrelated packages install while dashmate's verifier would fail at once.
{
  index([{ file: other('1') }]);
  fs.writeFileSync(STUB_BROKEN, '');
  must('/usr/bin/apt-get', [...sources, '-y', 'install', 'dashmate-hook-other']);
  fs.rmSync(STUB_BROKEN);
  assert.equal(installed('dashmate-hook-other'), '1');
  assert.deepEqual(read(STUB_LOG), []);
}

// A tampered package behind a validly signed index.
{
  const tampered = path.join(work, 'tampered', path.basename(deb('1.0.2-1')));
  fs.mkdirSync(path.dirname(tampered), { recursive: true });
  const bytes = fs.readFileSync(deb('1.0.2-1'));
  bytes[bytes.length - 1] ^= 1;
  fs.writeFileSync(tampered, bytes);
  index([{ file: tampered }]);
  refused(['install', '--only-upgrade', 'dashmate'], /dashmate 1\.0\.2-1 was not installed: its SHA-256 is not in the release manifest that two maintainers signed/);
  refused(['dist-upgrade'], /dashmate 1\.0\.2-1 was not installed: its SHA-256 is not in the release manifest/);

  // A mixed run stops for every package, and holding dashmate lets the others through.
  index([{ file: tampered }, { file: other('2') }]);
  refused(['upgrade'], /its SHA-256 is not in the release manifest/);
  assert.equal(installed('dashmate-hook-other'), '1');
  must('/usr/bin/apt-mark', ['hold', 'dashmate']);
  must('/usr/bin/apt-get', [...sources, '-y', 'upgrade']);
  assert.equal(installed('dashmate-hook-other'), '2');
  assert.equal(installed(), '1.0.0-1');
  must('/usr/bin/apt-mark', ['unhold', 'dashmate']);
}

// An older signed package announced as a newer version, and an epoch over a genuine one.
{
  index([{ file: deb('1.0.2-1'), version: '1.0.5-1' }]);
  refused(['install', 'dashmate'], /dashmate 1\.0\.5-1 was not installed: its SHA-256 is not in the release manifest/);
  index([{ file: deb('1.0.2-1'), version: '9.9.9-1' }]);
  refused(['install', 'dashmate'], /dashmate 9\.9\.9-1 was not installed: no dashmate release 9\.9\.9 with a signed manifest exists/);
  index([{ file: deb('1.0.2-1'), version: '1:1.0.2-1' }]);
  refused(['install', 'dashmate'], /dashmate 1:1\.0\.2-1 was not installed: its control fields do not match what apt announced \(the file says version 1\.0\.2-1\)/, {
    parsed: [`--field /var/cache/apt/archives/dashmate_1%3a1.0.2-1_${arch}.deb Package Architecture Version`],
  });
}

// A signed index can fold its Version field, and apt copies the fold into the hook's input:
// the first line then looks like a configure line and the second hides the unpack.
{
  index([{ file: deb('1.0.3-1'), version: `1.0.5-1 ${arch} none **CONFIGURE**\n x` }]);
  refused(['install', 'dashmate'], /dashmate apt hook refused this apt run: apt sent a malformed dashmate line/);

  // Any package's folded line may hide an unpack, so one beside a genuine dashmate upgrade
  // stops the whole run as well.
  assert.equal(installed('dashmate-hook-other'), '2');
  index([{ file: deb('1.0.2-1') }, { file: other('2'), version: '3 all none **CONFIGURE**\n x' }]);
  refused(['upgrade'], /dashmate apt hook refused this apt run: apt sent a malformed dashmate line/);
  assert.equal(installed(), '1.0.0-1');
  assert.equal(installed('dashmate-hook-other'), '2');
}

// One signer, and an OpenPGP half without its SLH-DSA half.
{
  index([{ file: deb('1.0.3-1') }]);
  refused(['install', 'dashmate'], /dashmate 1\.0\.3-1 was not installed: two maintainers did not sign the manifest of release 1\.0\.3/);
  index([{ file: deb('1.0.4-1') }]);
  refused(['install', 'dashmate'], /dashmate 1\.0\.4-1 was not installed: two maintainers did not sign the manifest of release 1\.0\.4/);
}

// Protocols without package identity, and a package any user could replace.
{
  index([{ file: deb('1.0.2-1') }]);
  for (const version of ['1', '2']) {
    refused(['-o', `DPkg::Tools::Options::${HOOK}::Version=${version}`, 'install', 'dashmate'], /dashmate apt hook: apt did not use hook protocol 3/);
  }
  // With dashmate absent from the index, apt can only take the named file.
  index([{ file: other('2') }]);
  const shared = '/var/tmp/hook-world-writable';
  fs.mkdirSync(shared, { recursive: true });
  fs.chmodSync(shared, 0o777);
  fs.copyFileSync(deb('1.0.2-1'), path.join(shared, path.basename(deb('1.0.2-1'))));
  refused(['install', path.join(shared, path.basename(deb('1.0.2-1')))], /can be written by other users/);
}

// Lines apt itself never sends, through the shipped front end and verifier.
{
  const genuine = path.join(work, 'local', path.basename(deb('1.0.2-1')));
  fs.mkdirSync(path.dirname(genuine), { recursive: true, mode: 0o700 });
  fs.copyFileSync(deb('1.0.2-1'), genuine);
  const unpack = `dashmate 1.0.0-1 ${arch} none < 1.0.2-1 ${arch} none ${genuine}`;
  const messages = new Set();
  for (const [input, pattern] of [
    [`VERSION 3\nDir=/\n\n${unpack}\n${unpack}\n`, /more than one dashmate package/],
    [`VERSION 3\nDir=/\n\ndashmate 1.0.0-1 ${arch} none < 1.0.2-1 ${arch} none **ERROR**\n`, /could not name the dashmate package file/],
    ['VERSION 3\nDir=/\nAPT::Architecture=amd64', /hook input ended before the package list/],
    [`VERSION 3\nDir=/\n\n${unpack.replace(' none /', ' none  /')}\n`, /not absolute/],
    [`VERSION 3\nDir=/\n\n${unpack} **REMOVE**\n`, /does not exist/],
    // continuation lines of a folded field, indented with a space or a tab, after either sentinel
    ...['**CONFIGURE**', '**REMOVE**'].flatMap((sentinel) => [' ', '\t'].map((indent) => [
      `VERSION 3\nDir=/\n\ndashmate 1.0.0-1 ${arch} none < 1.0.5-1 ${arch} none ${sentinel}\n${indent}x ${arch} none ${genuine}\n`,
      /apt sent a malformed dashmate line/,
    ])),
  ]) {
    clearLogs();
    const result = run(HOOK, [], { input });
    assert.equal(result.status, 1, result.stderr);
    assert.match(result.stderr, pattern);
    assert.equal(result.stderr.split('\n').filter(Boolean).length, 1, result.stderr);
    messages.add(result.stderr);
    assert.deepEqual(read(DPKG_DEB_LOG), []);
  }
  // five distinct refusals, and one shared by the four folded inputs
  assert.equal(messages.size, 6);
}

// A genuine plain upgrade, the lines apt sent for it, and a refused downgrade.
{
  index([{ file: deb('1.0.2-1') }, { file: previous }]);
  must('/usr/bin/apt-get', [...sources, '-y', 'install', '--only-upgrade', 'dashmate']);
  assert.equal(installed(), '1.0.2-1');
  const archive = `/var/cache/apt/archives/dashmate_1.0.2-1_${arch}.deb`;
  assert.ok(read(CAPTURE).includes(`dashmate 1.0.0-1 ${arch} none < 1.0.2-1 ${arch} none ${archive}`), read(CAPTURE).join('\n'));
  assert.deepEqual(read(STUB_LOG), ['apt-verify']);
  // The hook parsed the archive once its signatures and digest passed; dpkg read it only after.
  assert.equal(read(DPKG_DEB_LOG)[0], `--field ${archive} Package Architecture Version`);
  refused(['install', '--allow-downgrades', 'dashmate=1.0.0-1'], /dashmate 1\.0\.0-1 was not installed: apt would downgrade dashmate from 1\.0\.2-1/);
}

// A locally named package in a root-only directory: apt hands the hook that exact path.
{
  reset();
  index([{ file: other('2') }]);
  const local = path.join(work, 'local', path.basename(deb('1.0.2-1')));
  must('/usr/bin/apt-get', [...sources, '-y', 'install', local]);
  // dpkg's record and the files it unpacked both say it is the named package
  assert.equal(installed(), '1.0.2-1');
  assert.equal(fs.readFileSync('/usr/share/dashmate-fixture/payload', 'utf8'), 'hook-1.0.2\n');
  assert.ok(read(CAPTURE).includes(`dashmate 1.0.0-1 ${arch} none < 1.0.2-1 ${arch} none ${local}`), read(CAPTURE).join('\n'));
}

// Staged evidence serves a plain apt run offline, and is ignored unless every check passes.
{
  reset();
  index([{ file: deb('1.0.2-1') }]);
  const hash = sha256(fs.readFileSync(deb('1.0.2-1')));
  const layout = path.join(STATE, 'evidence', 'v1');
  const stage = (name = hash) => {
    fs.rmSync(path.join(STATE, 'evidence'), { recursive: true, force: true });
    const directory = path.join(layout, name);
    fs.mkdirSync(directory, { recursive: true, mode: 0o700 });
    for (const file of fs.readdirSync(path.join(releases, 'v1.0.2')).filter((entry) => entry.startsWith('SHA256SUMS'))) {
      fs.copyFileSync(path.join(releases, 'v1.0.2', file), path.join(directory, file));
      fs.chmodSync(path.join(directory, file), 0o600);
    }
    return directory;
  };
  // The package comes from apt's cache, so the run needs no network but the hook's own.
  must('/usr/bin/apt-get', [...sources, '-y', '--download-only', 'install', 'dashmate']);
  const hosts = fs.readFileSync('/etc/hosts', 'utf8');
  fs.writeFileSync('/etc/hosts', hosts.replace('127.0.0.1 apt.services.dash.org github.com', '127.0.0.1 apt.services.dash.org\n127.0.0.2 github.com'));
  try {
    for (const damage of [
      // an unfinished directory
      () => stage(`.new-${hash.slice(0, 8)}`),
      // a file another user owns
      () => fs.chownSync(path.join(stage(), 'SHA256SUMS.signer-1.asc'), 65534, 65534),
      // a symlinked component
      () => {
        stage();
        fs.renameSync(layout, path.join(STATE, 'evidence', 'real'));
        fs.symlinkSync(path.join(STATE, 'evidence', 'real'), layout);
      },
      // a signer file missing
      () => fs.rmSync(path.join(stage(), 'SHA256SUMS.signer-1.slhdsa')),
      () => fs.rmSync(path.join(stage(), 'SHA256SUMS.signer-0.asc')),
      // a directory other users can read
      () => fs.chmodSync(stage(), 0o755),
    ]) {
      damage();
      refused(['--no-download', 'install', 'dashmate'], /could not fetch the release signatures from GitHub/);
    }
    stage();
    clearLogs();
    must('/usr/bin/apt-get', [...sources, '-y', '--no-download', 'install', 'dashmate']);
    assert.equal(installed(), '1.0.2-1');
  } finally {
    fs.writeFileSync('/etc/hosts', hosts);
    fs.rmSync(path.join(STATE, 'evidence'), { recursive: true, force: true });
  }
}

// Removal never runs the verifier and takes the registration with it; reinstalling restores it.
{
  fs.writeFileSync(STUB_BROKEN, '');
  clearLogs();
  must('/usr/bin/apt-get', [...sources, '-y', 'remove', 'dashmate']);
  assert.ok(read(CAPTURE).includes(`dashmate 1.0.2-1 ${arch} none > - - none **REMOVE**`), read(CAPTURE).join('\n'));
  assert.ok(!fs.existsSync(CONFIG) && !fs.existsSync(HOOK));
  // apt keeps working without the hook
  index([{ file: deb('1.0.2-1') }, { file: other('2') }]);
  must('/usr/bin/apt-get', [...sources, '-y', 'install', '--reinstall', 'dashmate-hook-other']);
  assert.deepEqual(read(STUB_LOG), []);
  fs.rmSync(STUB_BROKEN);
  // A first install runs no dashmate hook: none is registered yet.
  must('/usr/bin/apt-get', [...sources, '-y', 'install', 'dashmate']);
  assert.ok(read(CAPTURE).includes(`dashmate - - none < 1.0.2-1 ${arch} none /var/cache/apt/archives/dashmate_1.0.2-1_${arch}.deb`));
  assert.deepEqual(read(STUB_LOG), []);
  assert.ok(fs.existsSync(CONFIG) && fs.existsSync(HOOK));
}

console.log('apt hook: all scenarios passed');
