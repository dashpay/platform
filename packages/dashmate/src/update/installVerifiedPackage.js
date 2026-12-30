import fs from 'node:fs';
import path from 'node:path';
import { createHash } from 'node:crypto';
import semver from 'semver';
import { DASHMATE_VERSION } from '../constants.js';
import { isUpdateWithinScope, waitHours } from './autoUpdatePolicy.js';
import { readState, writeState } from './autoUpdateState.js';
import { DEB_STATE_DIR, SUPERVISOR_ENV } from './packageEnvironment.js';
import { debAssetName, debVersionToApplicationVersion } from './debVersion.js';
import resolveUpdateCandidate, { defaultRunCommand } from './resolveUpdateCandidate.js';
import verifyRelease from './release/verifyRelease.js';
import { AUTO_UPDATE_DEADLINE_EXCEEDED } from './autoUpdateDeadline.js';
import { defaultRunTransaction, PACKAGE_LAUNCH_REFUSED, PACKAGE_STATE, sanitizeOutput } from './upgradePackage.js';
import { dashSources, assertFallbackAllowed } from './release/aptPolicy.js';
import { prepareLocalInstall } from './release/localDeb.js';
import { parseReleaseMetadata } from './release/metadata.js';
import { RELEASE_POLICY, RELEASE_SIGNERS } from './release/policy.js';
import { EVIDENCE_LAYOUT } from './release/aptHook.js';
import {
  APT_POOL, clampRetryAt, fetchRelease, discoverReleases, GITHUB, PACKAGE_LIMIT,
} from './release/fetchRelease.js';

export { assertFallbackAllowed };

const HOUR = 3600000;
const APT_FRESHNESS = 48 * HOUR;
// A slow or hostile apt pool must leave most of the tick for the GitHub copy of the same signed package,
// while an honest pool on a link of about 530 KB/s still delivers a 90 MB package.
const POOL_BUDGET = 180000;
const aptEnvironment = { ...SUPERVISOR_ENV, DEBIAN_FRONTEND: 'noninteractive' };
export function preflight(policy, signers = RELEASE_SIGNERS) {
  if (signers.length < RELEASE_POLICY.unattendedThreshold) { return { outcome: 'awaiting-signers' }; }
  return policy ? null : { outcome: 'not-locked-in' };
}

function saveHistory(file, history) {
  const { approvals, nextAttempt, resumeBelow } = history;
  writeState(file, { approvals, nextAttempt, resumeBelow });
}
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
    || ![pending.version, pending.previous].includes(current.version))) {
    throw new Error('dpkg state differs from the verified transaction. Inspect the interrupted installation before applying.');
  }
  if (pending.version) { fs.unlinkSync(receipt); }
  return current;
}

function recentObservations(state, now) {
  return Object.entries(state.approvals ?? {}).filter(([, seen]) => now - seen.lastSeenAt < 7 * 24 * HOUR);
}

// A read-only estimate for dry runs: it trusts the apt policy's candidate and recorded manifest
// observations without fetching or verifying a manifest, so the real run may choose another source.
export function previewPackage(
  candidate,
  policy,
  stateFile = path.join(DEB_STATE_DIR, 'releases.json'),
  dashmateVersion = DASHMATE_VERSION,
) {
  const result = {
    outcome: candidate.state,
    message: candidate.message,
    newerOutsidePolicy: candidate.details?.newerOutsidePolicy,
    packageState: PACKAGE_STATE.UNCHANGED,
  };
  const aptAvailable = candidate.state === 'update-available';
  const aptUnavailable = candidate.reason === 'apt-failed';
  if (!aptAvailable && !aptUnavailable && candidate.state !== 'up-to-date') { return result; }
  const now = Date.now();
  const observations = recentObservations(readState(stateFile), now).map(([, seen]) => seen)
    .sort((a, b) => b.lastSeenAt - a.lastSeenAt);
  // A manifest can change for the same version. Use its most recent observation for the preview.
  const latest = new Map();
  for (const seen of observations) {
    if (!latest.has(seen.version)) { latest.set(seen.version, seen); }
  }
  const eligible = [...latest.values()]
    .filter((release) => policy.permits(release, aptAvailable && release.version === candidate.installableVersion))
    .sort((a, b) => semver.rcompare(a.version, b.version));
  for (const release of eligible) {
    const { version, since } = release;
    const apt = aptAvailable && candidate.installableVersion === version;
    const age = now - since;
    if (age >= waitHours(dashmateVersion, version) * HOUR && (apt || aptUnavailable || age >= APT_FRESHNESS)) {
      return { ...result, outcome: 'update-available', version, message: `Verified Dashmate ${version} is available.` };
    }
  }
  const recorded = latest.get(candidate.installableVersion);
  if (!eligible.length && aptAvailable && recorded) {
    return { ...result, outcome: recorded.unattended === false ? 'manual-only' : 'outside-policy', version: recorded.version };
  }
  const version = eligible[0]?.version ?? (aptAvailable && candidate.installableVersion);
  if (version) { return { ...result, outcome: 'soaking', version, message: `Waiting for Dashmate ${version}.` }; }
  return result;
}

export function packageFailure(error) {
  const packageState = error.packageState ?? PACKAGE_STATE.UNCHANGED;
  let outcome = error.outcome ?? (packageState === PACKAGE_STATE.UNCHANGED ? 'unknown' : 'failed');
  if (error.code === AUTO_UPDATE_DEADLINE_EXCEEDED) { outcome = 'deferred'; }
  if (error.code === PACKAGE_LAUNCH_REFUSED) { outcome = 'outside-policy'; }
  return {
    outcome,
    stage: error.stage ?? 'pre-install',
    packageState,
    message: sanitizeOutput(error.message),
    newerOutsidePolicy: error.newerOutsidePolicy,
  };
}

function privateDirectory(directory, uid = 0) {
  // eslint-disable-next-line no-bitwise
  const fd = fs.openSync(directory, fs.constants.O_NOFOLLOW | fs.constants.O_DIRECTORY);
  try {
    const stat = fs.fstatSync(fd);
    // eslint-disable-next-line no-bitwise
    if (stat.uid !== uid || (stat.mode & 0o777) !== 0o700) { throw new Error('Unsafe package transaction directory'); }
  } finally {
    fs.closeSync(fd);
  }
}

/**
 * Create a private directory under the package state directory, or empty the one a previous
 * run left behind, such as after a crash.
 */
export function emptyPrivateDirectory(directory, uid = 0) {
  fs.mkdirSync(directory, { recursive: true, mode: 0o700 });
  privateDirectory(directory, uid);
  for (const dead of fs.readdirSync(directory)) {
    fs.rmSync(path.join(directory, dead), { recursive: true, force: true });
  }
}

function syncDirectory(directory) {
  const fd = fs.openSync(directory, fs.constants.O_RDONLY);
  try {
    fs.fsyncSync(fd);
  } finally {
    fs.closeSync(fd);
  }
}

/**
 * Publish the verified evidence of a package where the apt hook finds it by the package's
 * SHA-256, so the hook can check this install without the network. The files are written
 * into a `.new-` directory, synced, and renamed into place, so the hook sees all or nothing.
 *
 * @return {string} the published directory, for the caller to remove
 */
export function publishEvidence(root, hash, { manifest, signatures }) {
  if (!/^[0-9a-f]{64}$/.test(hash)) { throw new Error('Invalid package digest'); }
  const layout = path.join(root, EVIDENCE_LAYOUT);
  for (const directory of [root, layout]) {
    fs.mkdirSync(directory, { recursive: true, mode: 0o700 });
    fs.chmodSync(directory, 0o700);
  }
  const staging = fs.mkdtempSync(path.join(layout, '.new-'));
  // Whatever exists under our name when a step fails, staging or published, is removed.
  let written = staging;
  try {
    const files = [['SHA256SUMS', manifest]];
    for (const [id, pair] of signatures) {
      for (const ext of ['asc', 'slhdsa']) {
        if (pair[ext]) { files.push([`SHA256SUMS.${id}.${ext}`, pair[ext]]); }
      }
    }
    for (const [name, bytes] of files) {
      const fd = fs.openSync(path.join(staging, name), 'wx', 0o600);
      try {
        fs.writeFileSync(fd, bytes);
        fs.fsyncSync(fd);
      } finally {
        fs.closeSync(fd);
      }
    }
    syncDirectory(staging);
    const target = path.join(layout, hash);
    fs.rmSync(target, { recursive: true, force: true });
    fs.renameSync(staging, target);
    written = target;
    syncDirectory(layout);
    return target;
  } catch (error) {
    try {
      fs.rmSync(written, { recursive: true, force: true });
    } catch {
      // The next install purges it; the original failure is what the caller needs.
    }
    throw error;
  }
}

export function permitted(
  version,
  { mode, policy, approvedMajor, prerelease },
  rebuild = false,
  dashmateVersion = DASHMATE_VERSION,
) {
  if (prerelease) { return mode === 'manual' && version === prerelease; }
  if (mode === 'unattended') { return isUpdateWithinScope(dashmateVersion, version, policy.scope, rebuild); }
  return semver.valid(version) === version && !semver.prerelease(version)
    && semver.major(version) === approvedMajor
    && (semver.gt(version, dashmateVersion) || (rebuild && version === dashmateVersion));
}

async function verifiedCandidate(version, directory, stateFile, { fetch, verify, signers }, unattended) {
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
  const hash = sha256(manifest);
  const threshold = unattended ? RELEASE_POLICY.unattendedThreshold : RELEASE_POLICY.threshold;
  let verified;
  try {
    verified = verify(manifest, signatures, { directory: staging, signers, threshold });
  } catch (error) {
    if (unattended && error.code === 'INSUFFICIENT_SIGNATURES') {
      const state = readState(stateFile);
      if (state.approvals?.[hash]) {
        delete state.approvals[hash];
        saveHistory(stateFile, state);
      }
    }
    throw error;
  }
  const { approved, files } = verified;
  const release = { version, files, approved, root, evidence: { manifest, signatures } };
  if (!unattended) { return release; }
  if (new Set(approved).size < threshold) { throw new Error('Insufficient distinct approvals'); }
  const asset = 'dashmate-release.json';
  if (!files.has(asset)) { throw new Error('Missing signed Dashmate release metadata'); }
  const bytes = await fetch(`${root}/${asset}`, { cap: 16384 });
  if (sha256(bytes) !== files.get(asset)) { throw new Error('Release metadata SHA-256 mismatch'); }
  const metadata = parseReleaseMetadata(bytes, version);
  const now = Date.now();
  const state = readState(stateFile);
  const approvals = Object.fromEntries(recentObservations(state, now));
  const since = approvals[hash]?.since ?? now;
  approvals[hash] = { ...metadata, since, lastSeenAt: now };
  saveHistory(stateFile, { ...state, approvals });
  return { ...release, metadata, age: now - since };
}

function releaseCopy(release, packageVersion, arch) {
  const { version, files } = release;
  let name;
  if (packageVersion) {
    name = debAssetName(packageVersion, arch);
  } else {
    const prefix = `dashmate_${version}-`;
    const suffix = `_${arch}.deb`;
    const names = [...files.keys()].filter((file) => file.startsWith(prefix) && file.endsWith(suffix)
      && /^[1-9]\d*$/.test(file.slice(prefix.length, -suffix.length)));
    if (names.length === 1) { [name] = names; }
  }
  if (!files.has(name)) { throw new Error('Signed manifest does not name the requested version and architecture.'); }
  return { ...release, packageVersion, name, hash: files.get(name) };
}

function aptFailure(result) {
  const detail = sanitizeOutput(
    result.stdout,
    result.stderr,
    result.spawnError?.message,
    result.ioError?.message,
    result.signal,
  ) || sanitizeOutput(result.message);
  let recovery = 'Inspect sudo dpkg --audit and sudo apt-get check before retrying.';
  if (/\block(?!::)/i.test(detail)) { recovery = 'Wait for the other apt or dpkg process to finish and retry.'; }
  else if (/interrupt|configure -a/i.test(detail)) { recovery = 'Run sudo dpkg --configure -a before retrying.'; }
  else if (/dependenc|unmet|broken/i.test(detail)) { recovery = 'Inspect sudo apt-get --simulate --fix-broken install before repairing dependencies.'; }
  return new Error(`apt-get failed. ${detail}\n${recovery}`);
}

function poolBudget(deadline, now = Date.now()) {
  if (deadline === undefined) { return POOL_BUDGET; }
  return Math.max(1000, Math.min(POOL_BUDGET, Math.floor((deadline - now) / 3)));
}

// A GitHub package transfer may use the rest of the tick, up to fetchRelease's own package limit.
// Without a deadline the default limit applies; null means no usable time remains.
function githubBudget(deadline, now = Date.now()) {
  if (deadline === undefined) { return undefined; }
  const remaining = deadline - now;
  return remaining < 1000 ? null : Math.min(600000, remaining);
}

// Download the package and check it against the signed manifest; returns its Debian version.
async function downloadPackage(url, file, candidate, installed, { run, fetch }, timeout) {
  const { version, packageVersion, hash, name } = candidate;
  const actual = await fetch(url, {
    cap: PACKAGE_LIMIT, destination: file, timeout,
  });
  if (actual !== hash) {
    throw Object.assign(new Error('Package SHA-256 differs from the signed manifest'), { packageMismatch: true });
  }
  const fields = await run('/usr/bin/dpkg-deb', ['--field', file, 'Package', 'Architecture', 'Version']);
  const debVersion = packageVersion ?? /^Version: (.+)$/m.exec(fields)?.[1];
  const expected = [`Architecture: ${installed.arch}`, 'Package: dashmate', `Version: ${debVersion}`];
  if (fields.trimEnd().split('\n').sort().join('\n') !== expected.join('\n')
    || debVersionToApplicationVersion(debVersion) !== version || !debVersion
    || name !== debAssetName(debVersion, installed.arch)) {
    throw Object.assign(new Error('Package control fields do not match verified identity'), { packageMismatch: true });
  }
  return debVersion;
}

async function prepareCandidate(candidate, options, directory, installed, {
  run, fetch, transaction, dashmateVersion,
}) {
  const { version, packageVersion, name } = candidate;
  if (!permitted(version, options, candidate.rebuild, dashmateVersion)) { throw new Error('Release is outside approved version policy.'); }
  if (options.mode === 'unattended' && candidate.age < waitHours(dashmateVersion, version) * HOUR) {
    return { outcome: 'soaking', message: `Soaking verified Dashmate ${version}.` };
  }
  const disk = fs.statfsSync(directory);
  if (disk.bavail * disk.bsize < PACKAGE_LIMIT) { throw new Error('Insufficient space for verified package'); }
  const file = path.join(directory, name);
  const github = `${candidate.root}/${name}`;
  const download = async (url, timeout) => {
    try {
      return await downloadPackage(url, file, candidate, installed, { run, fetch }, timeout);
    } catch (error) {
      // EEXIST means this attempt did not create the file, so it is not ours to remove.
      if (error.code !== 'EEXIST') { fs.rmSync(file, { force: true }); }
      throw error;
    }
  };
  const outOfTime = { outcome: 'deferred', message: 'The tick ran out of time before downloading the verified package.' };
  let debVersion;
  let note;
  if (githubBudget(options.deadline) === null) { return outOfTime; }
  if (candidate.fromApt) {
    const pool = `${APT_POOL}/dashmate_${packageVersion.replace(/^\d+:/, '')}_${installed.arch}.deb`;
    try {
      debVersion = await download(pool, poolBudget(options.deadline));
    } catch (poolError) {
      // The signed manifest names identical bytes on GitHub, and apt's policy already selected this
      // version, so retrying there needs no fallback pin check. Pool failures never set a backoff.
      const poolCause = sanitizeOutput(poolError.message);
      const budget = githubBudget(options.deadline);
      if (budget === null) {
        return { ...outOfTime, message: `${outOfTime.message} The Dash apt pool package was unusable (${poolCause}).` };
      }
      try {
        debVersion = await download(github, budget);
      } catch (githubError) {
        const githubCause = sanitizeOutput(githubError.message);
        if (githubError.packageMismatch) {
          // GitHub served the signed package, so the package apt describes does not match the release.
          throw Object.assign(new Error(`No package matches both the signed manifest and apt's version ${packageVersion} `
            + `(apt pool: ${poolCause}; GitHub: ${githubCause})`), { aptUnusable: true });
        }
        throw Object.assign(new Error(`The Dash apt pool package was unusable (${poolCause}), `
          + `and downloading it from GitHub failed: ${githubCause}`, { cause: githubError }), {
          nextAttempt: githubError.nextAttempt,
          verifierUnavailable: githubError.verifierUnavailable,
        });
      }
      note = `The Dash apt pool package was unusable (${poolCause}); used the identical signed package from GitHub.`;
    }
  } else {
    debVersion = await download(github, githubBudget(options.deadline));
  }
  const audit = await transaction('/usr/bin/dpkg', ['--audit'], { env: aptEnvironment, cwd: '/', timeout: 30000 });
  if (audit.exitCode !== 0 || audit.ioError || audit.spawnError || audit.stderr.trim() || audit.stdout.trim()) {
    const report = sanitizeOutput(audit.stdout, audit.stderr, audit.spawnError?.message, audit.ioError?.message);
    throw Object.assign(new Error(`dpkg --audit failed. ${report}\nInspect sudo dpkg --audit and run sudo dpkg --configure -a before retrying.`), {
      stage: 'dpkg-audit',
    });
  }
  let aptArgs;
  try {
    aptArgs = await prepareLocalInstall(file, run);
  } catch (error) {
    throw Object.assign(aptFailure(error), { stage: 'apt-prepare' });
  }
  return {
    aptArgs,
    version,
    packageVersion: debVersion,
    approved: candidate.approved,
    metadata: candidate.metadata,
    rebuild: candidate.rebuild,
    fallback: !candidate.fromApt,
    note,
    hash: candidate.hash,
    evidence: candidate.evidence,
  };
}

async function installCandidate(prepared, options, installed, receipt, {
  run, transaction, fallbackGuard, evidence,
}) {
  const { aptArgs, version, packageVersion } = prepared;
  await run('/usr/bin/dpkg', ['--compare-versions', packageVersion, 'gt', installed.version]);
  options.assertLock();
  const unattended = options.mode === 'unattended';
  const lease = unattended ? await options.authorize({
    metadata: prepared.metadata, installableVersion: version, reason: prepared.rebuild ? 'package-rebuild-available' : undefined,
  }) : null;
  if (unattended && !lease) {
    throw Object.assign(new Error('Automatic update authorization expired.'), { outcome: 'outside-policy' });
  }
  let release;
  let spawned = false;
  let staged;
  let stage = 'apt-install';
  // Evidence left behind is purged by the next install, so failing to remove it is only a warning.
  const removeStaged = () => {
    if (!staged) { return undefined; }
    const target = staged;
    staged = undefined;
    try {
      fs.rmSync(target, { recursive: true, force: true });
      return undefined;
    } catch (error) {
      return `Could not remove the evidence staged for the apt hook at ${target}: ${sanitizeOutput(error.message)}`;
    }
  };
  const releaseLeases = () => {
    release ??= Promise.resolve().then(() => lease?.release());
    // Observe rejections until the child closes and the caller can report the failure.
    release.catch(() => {});
    return release;
  };
  try {
    if (prepared.fallback) { await fallbackGuard(run); }
    const current = await installedPackage(run);
    if (current.held || current.version !== installed.version) { throw new Error('Installed package changed or is held'); }
    lease?.assertHeld();
    options.assertLock();
    if (unattended && new Set(prepared.approved).size < RELEASE_POLICY.unattendedThreshold) {
      throw new Error('Insufficient distinct release approvals at install');
    }
    staged = publishEvidence(evidence, prepared.hash, prepared.evidence);
    // Staging takes time, so the lease, the lock and the deadline are checked after it.
    lease?.assertHeld();
    options.assertLock();
    const remaining = unattended && options.deadline !== undefined ? options.deadline - Date.now() : 1800000;
    const timeout = Math.min(1800000, remaining);
    if (timeout <= 0) { return { outcome: 'deferred', message: 'The tick ran out of time before package installation.' }; }
    writeState(receipt, { version: packageVersion, arch: current.arch, previous: current.version });
    // Flushing the receipt can outlast the lease. No installer has started yet.
    if (lease) {
      try {
        lease.assertHeld();
        options.assertLock();
      } catch (error) {
        fs.rmSync(receipt, { force: true });
        throw error;
      }
    }
    const result = await transaction('/usr/bin/apt-get', aptArgs, {
      cwd: '/', env: aptEnvironment, timeout, onSpawn() { spawned = true; releaseLeases(); },
    });
    if (result.exitCode !== 0 || result.ioError || result.spawnError) {
      throw aptFailure(result);
    }
    await releaseLeases();
    stage = 'verify-installed';
    const readback = await installedPackage(run);
    if (readback.version !== packageVersion || readback.arch !== installed.arch || readback.held) {
      throw new Error('Installed package did not match the verified package');
    }
    fs.unlinkSync(receipt);
    const warning = removeStaged();
    return warning ? { outcome: 'upgraded', version, message: warning } : { outcome: 'upgraded', version };
  } catch (error) {
    if (spawned) {
      error.stage = stage;
      const after = await installedPackage(run).catch(() => null);
      if (after?.version !== installed.version || after.arch !== installed.arch) {
        error.packageState = PACKAGE_STATE.UNCERTAIN;
      } else {
        fs.rmSync(receipt, { force: true });
      }
    }
    throw error;
  } finally {
    // Never throws, so neither the outcome nor the lease release depends on it.
    removeStaged();
    if (release) { await release.catch(() => {}); }
    else { await releaseLeases(); }
  }
}

// The caller holds the tick lock and supplies a freshly opened private transaction directory.
export async function runVerifiedTransaction(options, directory, {
  run = defaultRunCommand, resolve = resolveUpdateCandidate, fetch = fetchRelease,
  verify = verifyRelease, signers = RELEASE_SIGNERS, transaction = defaultRunTransaction,
  stateDir = DEB_STATE_DIR, fallbackGuard = assertFallbackAllowed, evidence = path.join(stateDir, 'evidence'),
  dashmateVersion = DASHMATE_VERSION,
} = {}) {
  const unattended = options.mode === 'unattended';
  const blocked = unattended && preflight(options.policy, signers);
  if (blocked) { return blocked; }
  const receipt = path.join(stateDir, 'package-install.json');
  const stateFile = path.join(stateDir, 'releases.json');
  const verifier = { fetch, verify, signers };
  const preparation = {
    run, fetch, transaction, dashmateVersion,
  };
  const installed = await configuredPackage(run, receipt);
  if (installed.held) { throw new Error('Dashmate is held'); }
  if (debVersionToApplicationVersion(installed.version) !== dashmateVersion) {
    if (options.mode === 'manual') { return { outcome: 'retry-installed', version: debVersionToApplicationVersion(installed.version) }; }
    throw new Error('Installed dashmate changed; retry');
  }
  let newerOutsidePolicy;
  const notes = [];
  try {
    const state = readState(stateFile);
    const now = Date.now();
    if (unattended && state.nextAttempt > now) {
      const nextAttempt = Math.min(now + 86400000, state.nextAttempt);
      if (nextAttempt !== state.nextAttempt) { saveHistory(stateFile, { ...state, nextAttempt }); }
      throw new Error(`Release source unavailable until ${new Date(nextAttempt).toISOString()}`);
    }
    const { parts, suites } = await dashSources(run, directory, installed.arch);
    if (options.prerelease && suites.every((suite) => suite === 'stable')) { throw new Error('Configure the testing suite for prereleases.'); }
    if (options.prerelease === dashmateVersion) { return { outcome: 'up-to-date' }; }
    let refreshed = true;
    try {
      await run('/usr/bin/apt-get', ['update', '-o', 'Dir::Etc::sourcelist=/dev/null', '-o', `Dir::Etc::sourceparts=${parts}`,
        '-o', 'APT::Get::List-Cleanup=0', '-o', 'APT::Update::Error-Mode=any'], { timeout: 120000 });
    } catch {
      refreshed = false;
    }
    const manualPolicy = options.approvedMajor === semver.major(dashmateVersion) ? 'minor' : 'major';
    const resolveApt = (below) => resolve({
      installMethod: { method: 'deb' },
      currentVersion: dashmateVersion,
      policy: options.policy?.scope ?? manualPolicy,
      prerelease: options.prerelease,
      suites,
      below,
    });
    const candidate = await resolveApt();
    newerOutsidePolicy = candidate.details?.newerOutsidePolicy;
    const eligibleApt = candidate.installableVersion
      && permitted(candidate.installableVersion, options, candidate.reason === 'package-rebuild-available', dashmateVersion);
    if (options.prerelease && !(refreshed && eligibleApt)) { throw new Error('Requested prerelease is unavailable in the configured apt suite.'); }
    // Cache the verification promise, including rejections. A Debian epoch or
    // revision belongs to an individual copy and must never enter this key.
    const cache = new Map();
    let held;
    let lastError;
    let lastPreparationError;
    let aptProblem;
    let prepared;
    let aptRelease;
    // Held releases never bound the search in the other source.
    const hold = (version, outcome, details) => {
      if (!held || semver.gt(version, held.version)) { held = { version, outcome, ...details }; }
    };
    const deadline = Date.now() + 20 * 60000;
    const resume = unattended && semver.valid(state.resumeBelow);
    let interrupted = false;
    const pause = (version) => {
      interrupted = true;
      // Step past this release if the tick already resumed at it, even if
      // apt checked older releases first. Otherwise retry it first next tick.
      saveHistory(stateFile, {
        ...readState(stateFile),
        resumeBelow: resume === semver.inc(version, 'patch') ? version : semver.inc(version, 'patch'),
      });
    };
    const consider = async (version, packageVersion, rebuild, immediate) => {
      if (!cache.has(version)) {
        if (unattended && Date.now() >= deadline) { pause(version); return null; }
        cache.set(version, verifiedCandidate(version, directory, stateFile, verifier, unattended));
      }
      let release;
      try {
        release = await cache.get(version);
      } catch (error) {
        if (unattended && error.code === 'INSUFFICIENT_SIGNATURES') {
          hold(version, 'awaiting-signatures', { approved: error.approved.length, required: error.required });
          return null;
        }
        throw error;
      }
      if (unattended && !options.policy.permits(release.metadata, rebuild)) {
        hold(version, release.metadata.unattended === false ? 'manual-only' : 'outside-policy', {
          blocker: options.policy.blocker(release.metadata, rebuild),
        });
        return null;
      }
      const copy = releaseCopy(release, packageVersion, installed.arch);
      const wait = Math.max(waitHours(dashmateVersion, version) * HOUR, immediate ? 0 : APT_FRESHNESS);
      if (unattended && copy.age < wait) {
        hold(version, 'soaking', { message: `Soaking verified Dashmate ${version}.` });
        return null;
      }
      return { ...copy, rebuild, fromApt: Boolean(packageVersion) };
    };
    const rejectApt = (version, packageVersion, error) => {
      aptProblem = `Dash apt offered Dashmate ${version} (package ${packageVersion}), but it is unusable: ${sanitizeOutput(error.message)}`;
      notes.push(aptProblem);
    };
    const attempted = new Set();
    const scanApt = async (start, lower) => {
      let current = start;
      while (refreshed && current?.installableVersion && !interrupted) {
        const { installableVersion: version, packageVersion, reason } = current;
        const rebuild = reason === 'package-rebuild-available';
        if (!permitted(version, options, rebuild, dashmateVersion) || attempted.has(packageVersion)) { break; }
        if (resume && (semver.lt(version, resume) !== lower)) {
          if (!lower) { break; }
        } else {
          attempted.add(packageVersion);
          try {
            const copy = await consider(version, packageVersion, rebuild, true);
            if (copy) { return copy; }
          } catch (error) {
            if (unattended && error.nextAttempt) { pause(version); }
            if (options.prerelease || error.nextAttempt || error.verifierUnavailable) { throw error; }
            rejectApt(version, packageVersion, error);
          }
        }
        if (!unattended) { break; }
        const previous = current;
        current = await resolveApt(packageVersion);
        if (current.packageVersion === previous.packageVersion) { break; }
      }
      return null;
    };
    aptRelease = await scanApt(candidate, Boolean(resume));
    let versions = [];
    let feedError;
    if (!options.prerelease) {
      try {
        const allowed = (v) => permitted(v, options, false, dashmateVersion);
        versions = await discoverReleases(fetch, dashmateVersion, allowed, options.policy?.locked, notes);
      } catch (error) {
        if (!aptRelease && !held) { throw error; }
        feedError = error;
      }
    }
    const discover = async (lower) => {
      for (const version of versions) {
        if (interrupted || (aptRelease && !semver.gt(version, aptRelease.version))) { return; }
        if (resume && semver.lt(version, resume) !== lower) { continue; }
        let preparing = false;
        try {
          const copy = await consider(version, null, false, !refreshed || aptProblem || !unattended);
          if (!copy) { continue; }
          await fallbackGuard(run);
          preparing = true;
          prepared = await prepareCandidate(copy, options, directory, installed, preparation);
          return;
        } catch (error) {
          if (error.verifierUnavailable) { throw error; }
          if (unattended && error.nextAttempt) { pause(version); }
          if ((aptRelease || held) && error.nextAttempt) {
            notes.push(`Could not check GitHub release ${version}: ${sanitizeOutput(error.message)}`);
            return;
          }
          if (aptRelease && error.outcome === 'deferred' && !preparing) { return; }
          if (error.nextAttempt || error.outcome === 'deferred') { throw error; }
          if (preparing) { lastPreparationError = error; }
          lastError = error;
        }
      }
    };
    // Resume below an interrupted release first, then wrap to newer versions.
    for (const lower of (resume ? [true, false] : [false])) {
      if (resume && !lower) { aptRelease = await scanApt(candidate, false); }
      while (!prepared) {
        await discover(lower);
        if (prepared || !aptRelease) { break; }
        try {
          prepared = await prepareCandidate(aptRelease, options, directory, installed, preparation);
        } catch (error) {
          if (!error.aptUnusable || options.prerelease) { throw error; }
          rejectApt(aptRelease.version, aptRelease.packageVersion, error);
          if (feedError && !unattended) { throw feedError; }
          aptRelease = unattended ? await scanApt(await resolveApt(aptRelease.packageVersion), lower) : null;
        }
      }
      if (prepared || interrupted) { break; }
    }
    if (resume && !interrupted) { saveHistory(stateFile, { ...readState(stateFile), resumeBelow: undefined }); }
    if (interrupted && !held && !prepared) { return { outcome: 'deferred', message: 'Release scan will resume next tick.' }; }
    if (lastPreparationError && !prepared) { throw lastPreparationError; }
    prepared ??= held;
    if (!prepared) {
      if (aptProblem) { throw new Error([aptProblem, lastError?.message].filter(Boolean).join(' ')); }
      if (!refreshed && lastError) { throw lastError; }
      if (candidate.installableVersion && !eligibleApt) {
        throw Object.assign(new Error('The available release is outside the approved version policy.'), { outcome: 'outside-policy' });
      }
      if (!refreshed || candidate.state === 'unknown') { throw new Error(candidate.message || 'Dash apt source unavailable'); }
      return { outcome: 'up-to-date', newerOutsidePolicy, message: lastError?.message };
    }
    // Report a skipped feed check only once a result is returned; a thrown feed error speaks for itself.
    if (feedError) { notes.push(`Could not check GitHub releases: ${sanitizeOutput(feedError.message)}`); }
    if (prepared.note) { notes.push(prepared.note); }
    const result = prepared.outcome ? prepared
      : await installCandidate(prepared, options, installed, receipt, {
        run, transaction, fallbackGuard, evidence,
      });
    const message = [result.message, ...notes].filter(Boolean).join(' ') || undefined;
    return { ...result, newerOutsidePolicy, message };
  } catch (error) {
    error.newerOutsidePolicy = newerOutsidePolicy;
    const context = notes.filter((note) => !error.message.includes(note));
    if (context.length) { error.message = [...context, error.message].join(' '); }
    if (error.nextAttempt && options.mode === 'unattended') {
      const now = Date.now();
      const nextAttempt = clampRetryAt(error.nextAttempt, now);
      saveHistory(stateFile, { ...readState(stateFile), nextAttempt });
    }
    throw error;
  }
}

// `services`, `dashmateVersion` among them, reach runVerifiedTransaction for tests; `stateDir` and `uid`
// exist for tests that cannot run as root.
export default async function installVerifiedPackage(options, { stateDir = DEB_STATE_DIR, uid = 0, ...services } = {}) {
  if (process.getuid?.() !== uid || !['unattended', 'manual'].includes(options.mode)) { throw new Error('Expected root package installer'); }
  if (options.prerelease) {
    if (options.mode !== 'manual') { throw new Error('Prereleases require manual approval.'); }
    exactPrerelease(options.prerelease);
  }
  options.assertLock();
  privateDirectory(stateDir, uid);
  const parent = path.join(stateDir, 'transaction');
  // Evidence a crashed run staged for the apt hook goes with its transaction.
  emptyPrivateDirectory(parent, uid);
  emptyPrivateDirectory(path.join(stateDir, 'evidence'), uid);
  const directory = fs.mkdtempSync(path.join(parent, 'package-'));
  try {
    privateDirectory(directory, uid);
    return await runVerifiedTransaction(options, directory, { stateDir, ...services });
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}
