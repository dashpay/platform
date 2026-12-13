import fs from 'node:fs';
import path from 'node:path';
import { createHash } from 'node:crypto';
import semver from 'semver';
import { DASHMATE_VERSION } from '../constants.js';
import { isUpdateWithinPolicy } from './autoUpdatePolicy.js';
import { readState, writeState } from './autoUpdateState.js';
import { DEB_STATE_DIR, SUPERVISOR_ENV } from './autoUpdateSupervisor.js';
import { debVersionToApplicationVersion } from './debVersion.js';
import resolveUpdateCandidate, { defaultRunCommand } from './resolveUpdateCandidate.js';
import verifyRelease from './release/verifyRelease.js';
import { prepareLocalInstall } from './release/localDeb.js';
import { RELEASE_SIGNERS } from './release/policy.js';
import {
  APT_POOL, fetchRelease, FEED_LIMIT, GITHUB, PACKAGE_LIMIT, releaseVersions,
} from './release/fetchRelease.js';

const HOUR = 3600000;
const sourceDirectory = '/etc/apt/sources.list.d';
const defaultReceipt = path.join(DEB_STATE_DIR, 'package-install.json');
// eslint-disable-next-line no-template-curly-in-string -- dpkg-query field syntax
const format = '-f=${Status}\t${Version}\t${Architecture}\n';
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

export function exactPrerelease(version) {
  if (typeof version !== 'string' || !/^\d+\.\d+\.\d+-(?:beta|rc)\.(?:0|[1-9]\d*)$/.test(version)
    || semver.valid(version) !== version) { throw new Error('Pass an exact beta or rc version, such as 5.3.0-rc.2.'); }
  return version;
}

export async function installedPackage(run = defaultRunCommand) {
  const arch = (await run('/usr/bin/dpkg', ['--print-architecture'])).trim();
  const line = await run('/usr/bin/dpkg-query', ['-W', format, 'dashmate']);
  const [status, version, architecture] = line.trimEnd().split('\t');
  if (!['amd64', 'arm64'].includes(arch) || architecture !== arch || !debVersionToApplicationVersion(version)
    || !['install ok installed', 'hold ok installed'].includes(status)) {
    throw new Error('dpkg did not report a fully configured dashmate for this host architecture.');
  }
  return { version, arch, held: status.startsWith('hold') };
}

export async function configuredPackage(run = defaultRunCommand, receipt = defaultReceipt) {
  const current = await installedPackage(run);
  const pending = readState(receipt);
  if (pending.version && (current.arch !== pending.arch
    || current.version !== pending.version)) {
    throw new Error('dpkg state differs from the verified transaction. Inspect the interrupted installation before applying.');
  }
  if (pending.version) { fs.unlinkSync(receipt); }
  return current;
}

export async function assertFallbackAllowed(run, files = fs) {
  const config = await run('/usr/bin/apt-config', ['shell', 'P', 'Dir::Etc::preferences/f', 'D', 'Dir::Etc::preferencesparts/d']);
  if (config.trim() !== "P='/etc/apt/preferences'\nD='/etc/apt/preferences.d/'") {
    throw new Error('Cannot establish apt pin policy for fallback.');
  }
  if (files.existsSync('/etc/apt/preferences') || files.readdirSync('/etc/apt/preferences.d')
    .some((file) => file !== 'dashmate.pref')
    || sha256(files.readFileSync('/etc/apt/preferences.d/dashmate.pref')) !== '12300f0468417d316409e8a4add7426054eacd4eb560b92a595923692b842b15') {
    throw new Error('Custom apt pin policy prevents GitHub fallback.');
  }
}

function privateDirectory(directory) {
  // eslint-disable-next-line no-bitwise
  const fd = fs.openSync(directory, fs.constants.O_NOFOLLOW | fs.constants.O_DIRECTORY);
  try {
    const stat = fs.fstatSync(fd);
    // eslint-disable-next-line no-bitwise
    if (stat.uid !== 0 || (stat.mode & 0o777) !== 0o700) { throw new Error('Unsafe package transaction directory'); }
  } finally {
    fs.closeSync(fd);
  }
}

export function permitted(version, { mode, policy, approvedMajor, prerelease }, rebuild = false) {
  if (prerelease) { return mode === 'manual' && version === prerelease; }
  if (mode === 'unattended') { return isUpdateWithinPolicy(DASHMATE_VERSION, version, policy, rebuild); }
  return semver.valid(version) === version && !semver.prerelease(version)
    && semver.major(version) === approvedMajor
    && (semver.gt(version, DASHMATE_VERSION) || (rebuild && version === DASHMATE_VERSION));
}

async function verifiedCandidate(version, packageVersion, arch, directory, stateFile, { fetch, verify, signers }) {
  if (!semver.valid(version) || semver.valid(version) !== version) { throw new Error('Invalid release version'); }
  const root = `${GITHUB}/releases/download/v${version}`;
  const manifest = await fetch(`${root}/SHA256SUMS`);
  const signatures = new Map();
  for (const signer of signers) {
    const pair = {};
    for (const ext of ['asc', 'slhdsa']) {
      try {
        pair[ext] = await fetch(`${root}/SHA256SUMS.${signer.id}.${ext}`);
      } catch (error) {
        if (error.status !== 404) { throw error; }
      }
    }
    signatures.set(signer.id, pair);
  }
  const staging = fs.mkdtempSync(path.join(directory, 'release-'));
  const { files } = verify(manifest, signatures, { directory: staging });
  let name;
  if (packageVersion) {
    name = `dashmate_${packageVersion.replace(/^\d+:/, '').replace(/~+/g, '.')}_${arch}.deb`;
  } else {
    const prefix = `dashmate_${version}-`;
    const suffix = `_${arch}.deb`;
    const names = [...files.keys()].filter((file) => file.startsWith(prefix) && file.endsWith(suffix)
      && /^[1-9]\d*$/.test(file.slice(prefix.length, -suffix.length)));
    if (names.length === 1) { [name] = names; }
  }
  if (!files.has(name)) { throw new Error('Signed manifest does not name the requested version and architecture.'); }
  const now = Date.now();
  const state = readState(stateFile);
  const seen = Object.fromEntries(Object.entries(state.seen ?? {}).filter(([, v]) => now - v.lastSeenAt < 168 * HOUR));
  const hash = sha256(manifest);
  const first = seen[hash]?.firstSeenAt ?? now;
  seen[hash] = { firstSeenAt: first, lastSeenAt: now };
  writeState(stateFile, { ...state, seen });
  return { version, packageVersion, name, hash: files.get(name), age: now - first, root };
}

async function prepareCandidate(candidate, options, directory, installed, run, fetch) {
  const { version, packageVersion, hash, name } = candidate;
  if (!permitted(version, options, candidate.rebuild)) { throw new Error('Release is outside approved version policy.'); }
  if (options.mode === 'unattended' && candidate.age < (options.policy === 'patch' ? 6 : 72) * HOUR) {
    return { outcome: 'soaking', message: `Soaking verified Dashmate ${version}.` };
  }
  const disk = fs.statfsSync(directory);
  if (disk.bavail * disk.bsize < PACKAGE_LIMIT) { throw new Error('Insufficient space for verified package'); }
  const file = path.join(directory, name);
  const url = candidate.fromApt
    ? `${APT_POOL}/dashmate_${packageVersion.replace(/^\d+:/, '')}_${installed.arch}.deb`
    : `${candidate.root}/${name}`;
  const actual = await fetch(url, {
    cap: PACKAGE_LIMIT, destination: file,
  });
  if (actual !== hash) { throw new Error('Package SHA-256 differs from the signed manifest'); }
  const fields = await run('/usr/bin/dpkg-deb', ['--field', file, 'Package', 'Architecture', 'Version']);
  const debVersion = packageVersion ?? /^Version: (.+)$/m.exec(fields)?.[1];
  const expected = [`Architecture: ${installed.arch}`, 'Package: dashmate', `Version: ${debVersion}`];
  const filenameVersion = debVersion?.replace(/^\d+:/, '').replace(/~+/g, '.');
  if (fields.trimEnd().split('\n').sort().join('\n') !== expected.join('\n')
    || debVersionToApplicationVersion(debVersion) !== version || name !== `dashmate_${filenameVersion}_${installed.arch}.deb`) {
    throw new Error('Package control fields do not match verified identity');
  }
  const aptArgs = await prepareLocalInstall(file, run);
  return { aptArgs, version, packageVersion: debVersion, age: candidate.age, rebuild: candidate.rebuild };
}

async function installCandidate(prepared, options, installed, run, receipt) {
  const { aptArgs, version, packageVersion } = prepared;
  const current = await installedPackage(run);
  if (current.held || current.version !== installed.version) { throw new Error('Installed package changed or is held'); }
  await run('/usr/bin/dpkg', ['--compare-versions', packageVersion, 'gt', current.version]);
  options.assertLock();
  const lease = options.mode === 'unattended' ? await options.authorize({
    installableVersion: version, reason: prepared.rebuild ? 'package-rebuild-available' : undefined,
  }) : null;
  if (options.mode === 'unattended' && !lease) { throw new Error('Automatic update authorization expired.'); }
  try {
    if (lease?.mode && prepared.age < (lease.mode === 'patch' ? 6 : 72) * HOUR) {
      return { outcome: 'soaking', message: `Soaking verified Dashmate ${version} under the current policy.` };
    }
    lease?.assertHeld();
    options.assertLock();
    writeState(receipt, { version: packageVersion, arch: current.arch });
    await run('/usr/bin/apt-get', aptArgs, {
      cwd: '/', timeout: 1800000, env: { ...SUPERVISOR_ENV, DEBIAN_FRONTEND: 'noninteractive' },
    });
  } catch (error) {
    // A failed apt invocation can leave the original package fully configured or the new one half unpacked.
    const afterFailure = await installedPackage(run).catch(() => null);
    if (afterFailure?.version === installed.version && afterFailure.arch === installed.arch) {
      fs.rmSync(receipt, { force: true });
    }
    throw error;
  } finally {
    await lease?.release();
  }
  const readback = await installedPackage(run);
  if (readback.version !== packageVersion || readback.arch !== installed.arch || readback.held) {
    throw new Error('Installed package did not match the verified package');
  }
  return { outcome: 'upgraded', version };
}

// The caller holds the tick lock and supplies a freshly opened private transaction directory.
export async function runVerifiedTransaction(options, directory, {
  run = defaultRunCommand, resolve = resolveUpdateCandidate, fetch = fetchRelease,
  verify = verifyRelease, signers = RELEASE_SIGNERS, sourcesDir = sourceDirectory,
  stateDir = DEB_STATE_DIR, fallbackGuard = assertFallbackAllowed,
} = {}) {
  const receipt = path.join(stateDir, 'package-install.json');
  const stateFile = path.join(stateDir, 'releases.json');
  const verifier = { fetch, verify, signers };
  const installed = await configuredPackage(run, receipt);
  if (installed.held) { throw new Error('Dashmate is held'); }
  if (debVersionToApplicationVersion(installed.version) !== DASHMATE_VERSION) { throw new Error('Installed dashmate changed; retry'); }
  try {
    const state = readState(stateFile);
    if (state.nextAttempt > Date.now()) { throw new Error(`Release source unavailable until ${new Date(state.nextAttempt).toISOString()}`); }
    const sources = ['dashmate.sources', 'dashmate-testing.sources']
      .map((name) => path.join(sourcesDir, name))
      .filter((file) => fs.existsSync(file))
      .map((file) => ({ file, text: fs.readFileSync(file, 'utf8') }))
      .filter(({ text }) => /^URIs: https:\/\/apt\.services\.dash\.org\/dashmate$/m.test(text)
        && !/^Enabled: no$/mi.test(text));
    const suites = sources.map(({ text }) => /^Suites: (stable|testing)$/m.exec(text)?.[1]);
    if (!suites.length || suites.includes(undefined)) { throw new Error('Cannot establish configured Dash apt source'); }
    if (options.prerelease && !suites.includes('testing')) { throw new Error('Configure the testing suite for prereleases.'); }
    const refreshSource = path.join(directory, 'refresh.sources');
    fs.writeFileSync(refreshSource, `${sources.map(({ text }) => text.trim()).join('\n\n')}\n`);
    let refreshed = true;
    try {
      await run('/usr/bin/apt-get', ['update', '-o', `Dir::Etc::sourcelist=${refreshSource}`, '-o', 'Dir::Etc::sourceparts=-',
        '-o', 'APT::Get::List-Cleanup=0', '-o', 'APT::Update::Error-Mode=any'], { timeout: 120000 });
    } catch {
      refreshed = false;
    }
    const manualPolicy = options.approvedMajor === semver.major(DASHMATE_VERSION) ? 'minor' : 'major';
    const candidate = await resolve({
      installMethod: { method: 'deb' },
      policy: options.policy ?? manualPolicy,
      prerelease: options.prerelease,
      suites,
    });
    const rebuild = candidate.reason === 'package-rebuild-available';
    const eligibleApt = candidate.installableVersion && permitted(candidate.installableVersion, options, rebuild);
    const fromApt = refreshed && eligibleApt;
    let prepared;
    if (options.prerelease && !fromApt) { throw new Error('Requested prerelease is unavailable in the configured testing suite.'); }
    if (!options.prerelease && (!refreshed || options.mode === 'unattended')) {
      const feed = await fetch(`${GITHUB}/releases.atom`, { cap: FEED_LIMIT });
      const versions = releaseVersions(feed, DASHMATE_VERSION, (v) => permitted(v, options));
      let lastError;
      for (const version of versions) {
        if (fromApt && !semver.gt(version, candidate.installableVersion)) { break; }
        try {
          const verified = await verifiedCandidate(version, null, installed.arch, directory, stateFile, verifier);
          if (!refreshed || verified.age > 48 * HOUR) {
            await fallbackGuard(run);
            prepared = await prepareCandidate(verified, options, directory, installed, run, fetch);
            break;
          }
        } catch (error) {
          if (error.nextAttempt) { throw error; }
          lastError = error;
        }
      }
      if (!prepared && !fromApt && lastError) { throw lastError; }
    }
    if (!prepared && fromApt) {
      const { installableVersion: version, packageVersion } = candidate;
      const verified = await verifiedCandidate(version, packageVersion, installed.arch, directory, stateFile, verifier);
      const aptRelease = { ...verified, fromApt: true, rebuild };
      prepared = await prepareCandidate(aptRelease, options, directory, installed, run, fetch);
    }
    if (!prepared) {
      if (candidate.installableVersion && !eligibleApt) {
        throw new Error('The available release is outside the approved version policy.');
      }
      if (!refreshed || candidate.state === 'unknown') { throw new Error(candidate.message || 'Dash apt source unavailable'); }
      return { outcome: 'up-to-date', newerOutsidePolicy: candidate.details?.newerOutsidePolicy };
    }
    return prepared.outcome ? prepared : await installCandidate(prepared, options, installed, run, receipt);
  } catch (error) {
    if (error.nextAttempt) { writeState(stateFile, { ...readState(stateFile), nextAttempt: error.nextAttempt }); }
    throw error;
  }
}

export default async function installVerifiedPackage(options) {
  if (process.getuid?.() !== 0 || !['unattended', 'manual'].includes(options.mode)) { throw new Error('Expected root package installer'); }
  if (options.prerelease) {
    if (options.mode !== 'manual') { throw new Error('Prereleases require manual approval.'); }
    exactPrerelease(options.prerelease);
  }
  options.assertLock();
  privateDirectory(DEB_STATE_DIR);
  const parent = path.join(DEB_STATE_DIR, 'transaction');
  fs.mkdirSync(parent, { recursive: true, mode: 0o700 });
  privateDirectory(parent);
  for (const dead of fs.readdirSync(parent)) { fs.rmSync(path.join(parent, dead), { recursive: true, force: true }); }
  const directory = fs.mkdtempSync(path.join(parent, 'package-'));
  try {
    privateDirectory(directory);
    return await runVerifiedTransaction(options, directory);
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}
