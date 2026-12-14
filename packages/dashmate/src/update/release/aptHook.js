import fs from 'node:fs';
import path from 'node:path';
import { createHash } from 'node:crypto';
import semver from 'semver';
import { DEB_STATE_DIR } from '../packageEnvironment.js';
import { debAssetName, debVersionToApplicationVersion } from '../debVersion.js';
import { defaultRunCommand } from '../resolveUpdateCandidate.js';
import verifyRelease from './verifyRelease.js';
import { RELEASE_SIGNERS } from './policy.js';
import { fetchRelease, GITHUB, PACKAGE_LIMIT } from './fetchRelease.js';
import { METADATA_LIMIT } from './manifest.js';

// apt runs this check for every package file it is about to hand to dpkg, through the hook
// registered in /etc/apt/apt.conf.d/90dashmate-verify. It accepts a dashmate package only when
// two maintainers signed a release manifest that names the file's SHA-256 under the name apt
// announced, and it reads nothing from the file before that holds.

export const HOOK_BUDGET = 60000;
export const HOOK_INPUT_LIMIT = 65536;
// The evidence a dashmate install leaves for the hook, keyed by the package's SHA-256.
export const EVIDENCE_LAYOUT = 'v1';
const FIELD = /^[\x21-\x7e]+$/;
// eslint-disable-next-line no-control-regex
const CONTROL = /[\u0000-\u001f\u007f-\u009f]/;
const MULTI_ARCH = ['none', 'same', 'foreign', 'allowed'];
const SENTINELS = ['**CONFIGURE**', '**REMOVE**'];
const READ_CHUNK = 1048576;

const HOLD = 'To install your other packages now, run sudo apt-mark hold dashmate, retry, '
  + 'then run sudo apt-mark unhold dashmate';
const REPORT = 'Do not install this file by other means; report it';
const UPGRADE = 'Install dashmate with sudo dashmate update --upgrade instead';
const LOCATION = 'Copy the package into a directory that only root can write and install it from there, '
  + 'or install dashmate with sudo dashmate update --upgrade';
const GUIDE = "See 'The apt hook' in the dashmate update guide";

/**
 * An error the hook reports as a refusal: what failed and what the operator can do.
 */
function refusal(reason, advice, version) {
  return Object.assign(new Error(reason), { refusal: { reason, advice, version } });
}

function oneLine(text) {
  // eslint-disable-next-line no-control-regex
  return String(text).replace(/[\u0000-\u001f\u007f-\u009f]+/g, ' ').trim().slice(0, 1000);
}

/**
 * The single line the hook prints on standard error when it refuses.
 */
export function refusalLine(error) {
  // A refusal stops every package of the apt run, so each one also names the way past it.
  const steps = (advice) => (advice.includes(HOLD) ? advice : `${advice}. ${HOLD}`);
  if (!error.refusal) {
    return `dashmate apt hook could not check dashmate: ${oneLine(error.message)}. Nothing was changed. ${steps(GUIDE)}.`;
  }
  const { reason, advice, version } = error.refusal;
  const subject = version ? `dashmate ${oneLine(version)} was not installed` : 'dashmate apt hook refused this apt run';
  return `${subject}: ${oneLine(reason)}. Nothing was changed. ${oneLine(steps(advice))}.`;
}

/**
 * Read the dashmate lines of apt's hook protocol 3 and return the one package to unpack.
 *
 * A line is eight fields, each separated by one space, then the action, taken whole: the
 * name, the installed version, architecture and multi-arch type (`- - none` when none is
 * installed), the direction, the new version, architecture and multi-arch type. Lines that
 * only configure or remove dashmate are dropped; anything else must be exactly one unpack.
 *
 * @param {Buffer} input
 */
export function parseHookInput(input) {
  let text;
  try {
    text = new TextDecoder('utf-8', { fatal: true }).decode(input);
  } catch {
    throw refusal('apt sent hook input that is not UTF-8', HOLD);
  }
  const lines = text.split('\n');
  if (lines.at(-1) === '') { lines.pop(); }
  const unpacks = [];
  for (const line of lines) {
    const fields = [];
    let rest = line;
    while (fields.length < 8 && rest.includes(' ')) {
      const end = rest.indexOf(' ');
      fields.push(rest.slice(0, end));
      rest = rest.slice(end + 1);
    }
    if (fields.length !== 8 || !fields.every((field) => FIELD.test(field)) || fields[0] !== 'dashmate') {
      throw refusal('apt sent a malformed dashmate line', HOLD);
    }
    const [, oldVersion, oldArch, oldMultiArch, direction, version, arch, multiArch] = fields;
    const action = rest;
    if (SENTINELS.includes(action)) { continue; }
    if (action === '**ERROR**') {
      throw refusal('apt could not name the dashmate package file it is about to install', HOLD);
    }
    if (!action.startsWith('/') || CONTROL.test(action)) {
      throw refusal('apt named the dashmate package file with a path that is not absolute or holds a control character', HOLD);
    }
    const fresh = oldVersion === '-';
    if ((fresh ? oldArch !== '-' || oldMultiArch !== 'none' : oldArch === '-' || !MULTI_ARCH.includes(oldMultiArch))
      || !['<', '=', '>'].includes(direction) || !MULTI_ARCH.includes(multiArch)) {
      throw refusal('apt sent a malformed dashmate line', HOLD);
    }
    if (version === '-' || arch === '-') {
      throw refusal('apt announced no version for the dashmate package it is about to install', HOLD);
    }
    unpacks.push({
      oldVersion: fresh ? null : oldVersion, direction, version, arch, file: action,
    });
  }
  if (unpacks.length !== 1) {
    throw refusal(unpacks.length ? 'apt is about to unpack more than one dashmate package in one run'
      : 'apt sent no dashmate package to check', HOLD);
  }
  return unpacks[0];
}

function components(target, base) {
  const prefix = base === '/' ? '/' : `${base}/`;
  if (!target.startsWith(prefix)) { return null; }
  const parts = target.slice(prefix.length).split('/');
  return parts.some((part) => ['', '.', '..'].includes(part)) ? null : parts;
}

/**
 * Check every path component from `base` down to `target` with lstat, never following a
 * symlink. Directories must belong to `uid` and be closed to writes by group and others, or,
 * at and below `privateFrom`, have mode 0700. Returns `{ stat }`, the lstat of `target`, when
 * `file` accepts it; `{ symlink }` naming the first component that is a symlink; or null.
 */
function checkChain(target, { base, uid }, { privateFrom, file }) {
  const parts = components(target, base);
  if (!parts) { return null; }
  const isPrivate = (directory) => privateFrom !== undefined
    && (directory === privateFrom || directory.startsWith(`${privateFrom}/`));
  const directoryOk = (stat, directory) => stat.isDirectory() && stat.uid === uid && (isPrivate(directory)
    // eslint-disable-next-line no-bitwise
    ? (stat.mode & 0o777) === 0o700 : (stat.mode & 0o022) === 0);
  let current = base;
  if (!directoryOk(fs.lstatSync(current), current)) { return null; }
  for (const [index, part] of parts.entries()) {
    current = current === '/' ? `/${part}` : `${current}/${part}`;
    const stat = fs.lstatSync(current);
    if (stat.isSymbolicLink()) { return { symlink: current }; }
    if (index === parts.length - 1) { return file(stat) ? { stat } : null; }
    if (!directoryOk(stat, current)) { return null; }
  }
  return null;
}

/**
 * Open a checked file once, without following a symlink, and confirm that the descriptor is
 * the file that was checked.
 */
function openChecked(target, checked, accept) {
  // eslint-disable-next-line no-bitwise
  const fd = fs.openSync(target, fs.constants.O_RDONLY | fs.constants.O_NOFOLLOW | fs.constants.O_NONBLOCK);
  const stat = fs.fstatSync(fd);
  if (stat.dev !== checked.dev || stat.ino !== checked.ino || !accept(stat)) {
    fs.closeSync(fd);
    return null;
  }
  return { fd, stat };
}

function packageFileOk({ uid }) {
  // No group may write the file, not even root's: its members need not be root, and dpkg opens
  // the file again after the hook.
  // eslint-disable-next-line no-bitwise
  return (stat) => stat.isFile() && stat.uid === uid && (stat.mode & 0o022) === 0
    && stat.size <= PACKAGE_LIMIT;
}

/**
 * The SHA-256 of the package file, read through the one descriptor the checks approved. dpkg
 * opens the path again later, so every directory above it must be closed to all but root.
 */
function hashPackage(file, context, version) {
  const unsafe = refusal(
    'its package file, or a directory above it, is not owned by root or can be written by other users',
    LOCATION,
    version,
  );
  let checked;
  try {
    checked = checkChain(file, context, { file: packageFileOk(context) });
  } catch (error) {
    if (['ENOENT', 'ENOTDIR', 'ELOOP'].includes(error.code)) {
      throw refusal('apt named a package file that does not exist', UPGRADE, version);
    }
    throw error;
  }
  if (checked?.symlink) {
    throw refusal(`the path of its package file passes through the symlink ${checked.symlink}`, LOCATION, version);
  }
  if (!checked) { throw unsafe; }
  let opened;
  try {
    opened = openChecked(file, checked.stat, packageFileOk(context));
  } catch (error) {
    if (error.code === 'ELOOP') { throw unsafe; }
    throw error;
  }
  if (!opened) { throw unsafe; }
  const hash = createHash('sha256');
  try {
    const buffer = Buffer.alloc(READ_CHUNK);
    let total = 0;
    for (;;) {
      const count = fs.readSync(opened.fd, buffer, 0, READ_CHUNK, null);
      if (count === 0) { break; }
      total += count;
      if (total > PACKAGE_LIMIT) { throw refusal('its package file is larger than any dashmate release', REPORT, version); }
      hash.update(buffer.subarray(0, count));
    }
  } finally {
    fs.closeSync(opened.fd);
  }
  return hash.digest('hex');
}

function readPrivateFile(file, context) {
  const accept = (stat) => stat.isFile() && stat.uid === context.uid
    // eslint-disable-next-line no-bitwise
    && (stat.mode & 0o777) === 0o600 && stat.size <= METADATA_LIMIT;
  let checked;
  try {
    checked = checkChain(file, context, { privateFrom: context.stateDir, file: accept });
  } catch (error) {
    // Only a missing file itself means "not staged"; every other failure discards the evidence.
    if (error.code === 'ENOENT' && fs.lstatSync(path.dirname(file)).isDirectory()) { return null; }
    throw error;
  }
  if (!checked?.stat) { throw new Error('Unsafe staged evidence'); }
  const opened = openChecked(file, checked.stat, accept);
  if (!opened) { throw new Error('Unsafe staged evidence'); }
  try {
    const buffer = Buffer.alloc(METADATA_LIMIT + 1);
    let length = 0;
    for (;;) {
      const count = fs.readSync(opened.fd, buffer, length, buffer.length - length, null);
      if (count === 0) { break; }
      length += count;
      if (length > METADATA_LIMIT) { throw new Error('Staged evidence exceeds its size limit'); }
    }
    return buffer.subarray(0, length);
  } finally {
    fs.closeSync(opened.fd);
  }
}

/**
 * Evidence a dashmate install staged for this exact package. Any failed check means there is
 * none: the hook then fetches the evidence, and staged evidence is verified like fetched.
 */
export function stagedEvidence(hash, { stateDir, base, uid, signers }) {
  if (!/^[0-9a-f]{64}$/.test(hash)) { return null; }
  const directory = `${stateDir}/evidence/${EVIDENCE_LAYOUT}/${hash}`;
  const context = { stateDir, base, uid };
  try {
    const manifest = readPrivateFile(`${directory}/SHA256SUMS`, context);
    if (!manifest) { return null; }
    const signatures = new Map();
    for (const { id } of signers) {
      const pair = {};
      for (const ext of ['asc', 'slhdsa']) {
        const bytes = readPrivateFile(`${directory}/SHA256SUMS.${id}.${ext}`, context);
        if (bytes) { pair[ext] = bytes; }
      }
      signatures.set(id, pair);
    }
    return { manifest, signatures };
  } catch {
    return null;
  }
}

function unavailable(version, cause) {
  return refusal(
    `could not fetch the release signatures from GitHub (${oneLine(cause?.message ?? 'time limit reached')})`,
    `Retry when GitHub is reachable, or install dashmate with sudo dashmate update --upgrade. ${HOLD}`,
    version,
  );
}

/**
 * The release evidence on GitHub for `version`, within one time budget. Only a 404 for a
 * signer file means that signer did not sign; any other failure is "could not verify".
 */
async function fetchEvidence(release, announced, { fetch, signers, deadline }) {
  const remaining = () => {
    const left = deadline - Date.now();
    if (left <= 0) { throw unavailable(announced); }
    return left;
  };
  const root = `${GITHUB}/releases/download/v${release}`;
  let manifest;
  try {
    manifest = await fetch(`${root}/SHA256SUMS`, { timeout: remaining() });
  } catch (error) {
    if (error.refusal) { throw error; }
    if (error.status === 404) {
      throw refusal(`no dashmate release ${release} with a signed manifest exists`, REPORT, announced);
    }
    throw unavailable(announced, error);
  }
  const signatures = new Map();
  for (const { id } of signers) {
    const pair = {};
    for (const ext of ['asc', 'slhdsa']) {
      try {
        pair[ext] = await fetch(`${root}/SHA256SUMS.${id}.${ext}`, { timeout: remaining() });
      } catch (error) {
        if (error.refusal) { throw error; }
        if (error.status !== 404) { throw unavailable(announced, error); }
      }
    }
    signatures.set(id, pair);
  }
  return { manifest, signatures };
}

function privateStateDirectory(stateDir, uid) {
  try {
    fs.mkdirSync(stateDir, { mode: 0o700 });
  } catch (error) {
    if (error.code !== 'EEXIST') { throw error; }
  }
  const stat = fs.lstatSync(stateDir);
  // eslint-disable-next-line no-bitwise
  if (!stat.isDirectory() || stat.uid !== uid || (stat.mode & 0o777) !== 0o700) {
    throw new Error(`${stateDir} is not a private root-owned directory`);
  }
  const hooks = path.join(stateDir, 'hook');
  fs.rmSync(hooks, { recursive: true, force: true });
  fs.mkdirSync(hooks, { mode: 0o700 });
  return hooks;
}

/**
 * Check the one dashmate package apt is about to unpack. Resolves when it may be unpacked and
 * throws otherwise.
 *
 * @param {Buffer} input the dashmate lines of apt's hook protocol 3
 */
export async function verifyAptInstall(input, {
  run = defaultRunCommand,
  fetch = fetchRelease,
  verify = verifyRelease,
  signers = RELEASE_SIGNERS,
  stateDir = DEB_STATE_DIR,
  base = '/',
  uid = 0,
  currentUid = process.getuid?.(),
  budget = HOOK_BUDGET,
} = {}) {
  if (currentUid !== uid) { throw refusal('the dashmate apt check must run as root', HOLD); }
  const unpack = parseHookInput(input);
  const { version: announced, arch } = unpack;
  if (unpack.direction === '>') {
    throw refusal(
      `apt would downgrade dashmate from ${unpack.oldVersion}`,
      `Install an older dashmate with sudo dpkg --install after checking it by hand as the installation guide describes. ${HOLD}`,
      announced,
    );
  }
  const hostArch = (await run('/usr/bin/dpkg', ['--print-architecture'])).trim();
  if (arch !== hostArch) {
    throw refusal(`its architecture ${arch} is not this host's architecture ${hostArch}`, HOLD, announced);
  }
  const release = debVersionToApplicationVersion(announced);
  if (!release || semver.valid(release) !== release) {
    throw refusal('its version does not name a dashmate release', HOLD, announced);
  }
  const name = debAssetName(announced, arch);
  const context = { base, uid };
  const hooks = privateStateDirectory(stateDir, uid);
  try {
    const hash = hashPackage(unpack.file, context, announced);
    const deadline = Date.now() + budget;
    const sources = [
      () => stagedEvidence(hash, {
        stateDir, base, uid, signers,
      }),
      () => fetchEvidence(release, announced, { fetch, signers, deadline }),
    ];
    let failure;
    let matched = false;
    for (const source of sources) {
      let evidence;
      try {
        evidence = await source();
      } catch (error) {
        if (!failure) { throw error; }
        // What the staged evidence already showed, such as a digest it does not name, says more
        // than a failed fallback, so it stays the reason.
        const { reason, advice } = failure.refusal;
        failure = refusal(`${reason}; GitHub fallback failed (${oneLine(error.message)})`, advice, announced);
        continue;
      }
      if (!evidence) { continue; }
      // verifyRelease creates SHA256SUMS exclusively, so every manifest gets its own directory.
      const directory = fs.mkdtempSync(path.join(hooks, 'manifest-'));
      let files;
      try {
        ({ files } = verify(evidence.manifest, evidence.signatures, { directory, signers }));
      } catch (error) {
        if (error.verifierUnavailable) {
          failure = refusal(`the signature verifier failed (${oneLine(error.message)})`, `${GUIDE}. ${HOLD}`, announced);
        } else {
          const unsigned = ['dev', 'alpha'].includes(semver.prerelease(release)?.[0]);
          const why = unsigned ? '; dev and alpha builds are never signed by two maintainers, so apt cannot install them' : '';
          failure = refusal(
            `two maintainers did not sign the manifest of release ${release} (${oneLine(error.message)})${why}`,
            unsigned ? `Install a dev or alpha build with sudo dpkg --install after checking it by hand. ${HOLD}` : REPORT,
            announced,
          );
        }
        continue;
      }
      if (files.get(name) === hash) {
        matched = true;
        break;
      }
      failure = refusal(files.has(name)
        ? 'its SHA-256 is not in the release manifest that two maintainers signed'
        : `the release manifest that two maintainers signed does not name ${name}`, REPORT, announced);
    }
    if (!matched) { throw failure; }
    // Only a file whose digest a signed manifest names is parsed.
    const fields = await run('/usr/bin/dpkg-deb', ['--field', unpack.file, 'Package', 'Architecture', 'Version']);
    const expected = [`Architecture: ${hostArch}`, 'Package: dashmate', `Version: ${announced}`];
    if (fields.replace(/\n$/, '').split('\n').sort().join('\n') !== expected.join('\n')) {
      const fileVersion = /^Version: (.*)$/m.exec(fields)?.[1];
      throw refusal(`its control fields do not match what apt announced (the file says version ${fileVersion})`, REPORT, announced);
    }
    return { version: announced, hash };
  } finally {
    fs.rmSync(hooks, { recursive: true, force: true });
  }
}

async function readInput(stream, limit) {
  const chunks = [];
  let length = 0;
  for await (const chunk of stream) {
    length += chunk.length;
    if (length > limit) { throw refusal('apt sent more hook input than any apt run needs', HOLD); }
    chunks.push(chunk);
  }
  return Buffer.concat(chunks);
}

/**
 * The command body: read apt's dashmate lines, check them, and print one line on refusal.
 *
 * @return {Promise<number>} the exit status for apt
 */
export async function runAptVerify(stdin, stderr, services = {}) {
  try {
    await verifyAptInstall(await readInput(stdin, HOOK_INPUT_LIMIT), services);
    return 0;
  } catch (error) {
    stderr.write(`${refusalLine(error)}\n`);
    return 1;
  }
}
