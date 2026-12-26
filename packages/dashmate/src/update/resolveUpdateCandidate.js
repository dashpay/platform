import childProcess from 'child_process';
import os from 'node:os';
import path from 'node:path';
import { promises as fsPromises, constants as fsConstants } from 'fs';
import semver from 'semver';
import { promisify } from 'util';

import { DASHMATE_VERSION } from '../constants.js';
import {
  BODY_STATUS,
  parseVersion,
  readCappedBody,
  sanitizeForLog,
} from '../util/remoteInput.js';
import { UPDATE_SCOPES, isFinalRelease, isUpdateWithinScope } from './autoUpdatePolicy.js';
import detectInstallMethod, { INSTALL_METHODS } from './detectInstallMethod.js';
import { debVersionToApplicationVersion, DEB_VERSION_REGEX } from './debVersion.js';
import {
  buildNpmEnv,
  isUsableAbsolutePath,
  locateNpmExecutable,
  normalizeNpmRegistry,
} from './npmRegistry.js';

export { debVersionToApplicationVersion } from './debVersion.js';

/**
 * Which version the channel that installed dashmate would install next, and whether it is
 * worth installing.
 *
 * The candidate always comes from the channel that will actually perform the upgrade: apt for
 * a `.deb` install, the npm registry for an npm install. Asking a third party — the GitHub
 * API, say — would mean the version an operator approves and the version the package manager
 * then installs are unrelated numbers, which makes the confirmation decorative, and it would
 * put an unauthenticated HTTP response in the decision path of the one channel whose whole
 * point is that it is signed.
 *
 * Two orderings are involved and they are deliberately kept apart. apt reports Debian versions
 * (`4.1.0~rc.3-1`), which order under dpkg's rules; dashmate has an application version
 * (`4.1.0-rc.3`), which orders under semver. For an apt candidate, dpkg compares the
 * package versions and the application version is used for display and consent.
 *
 * Every version string is validated at the boundary before it is returned, printed or could
 * reach a package-manager argument. npm accepts `git+https://…`, `file:…`, `https://….tgz` and
 * `npm:` aliases wherever it accepts a version, so nothing but a strict version shape may reach
 * `npm install -g dashmate@<spec>`, whatever the registry returned. Passing arguments with
 * execFile and no shell does not change that: the specifier is one argument either way. That
 * validation, and the printing of anything a remote host chose, come from `util/remoteInput`,
 * so there is one definition of what a version may look like.
 *
 * Never throws. A missing apt, an unreachable registry, a rate limit, malformed output — all
 * of them degrade to a labelled unknown carrying a machine-readable reason. Unknown is its own
 * state precisely because it must never be read as "no update available".
 *
 * Read-only and unprivileged: this resolves what *would* happen, it never installs anything.
 */

export const CANDIDATE_STATE = {
  UPDATE_AVAILABLE: 'update-available',
  UP_TO_DATE: 'up-to-date',
  UNKNOWN: 'unknown',
};

export const CANDIDATE_REASON = {
  // decided
  NEWER_VERSION_AVAILABLE: 'newer-version-available',
  PRERELEASE_AVAILABLE: 'prerelease-available',
  PACKAGE_REBUILD_AVAILABLE: 'package-rebuild-available',
  ALREADY_CURRENT: 'already-current',
  CANDIDATE_OLDER: 'candidate-older',
  // channel
  UNSUPPORTED_INSTALL_METHOD: 'unsupported-install-method',
  AMBIGUOUS_INSTALL_METHOD: 'ambiguous-install-method',
  UNSUPPORTED_PLATFORM: 'unsupported-platform',
  // apt
  APT_MISSING: 'apt-missing',
  APT_AMBIGUOUS_SOURCE: 'apt-ambiguous-source',
  APT_SOURCES_MISSING: 'apt-sources-missing',
  APT_FAILED: 'apt-failed',
  APT_OUTPUT_MALFORMED: 'apt-output-malformed',
  APT_NO_CANDIDATE: 'apt-no-candidate',
  DEB_VERSION_UNMAPPABLE: 'deb-version-unmappable',
  PACKAGE_REBUILD_UNDETERMINED: 'package-rebuild-undetermined',
  PACKAGE_HELD: 'package-held',
  // npm registry
  REGISTRY_INVALID: 'registry-invalid',
  REGISTRY_CONFIG_UNREADABLE: 'registry-config-unreadable',
  REGISTRY_UNREACHABLE: 'registry-unreachable',
  REGISTRY_ERROR: 'registry-error',
  REGISTRY_RATE_LIMITED: 'registry-rate-limited',
  REGISTRY_PACKAGE_MISSING: 'registry-package-missing',
  REGISTRY_RESPONSE_MALFORMED: 'registry-response-malformed',
  REGISTRY_RESPONSE_TOO_LARGE: 'registry-response-too-large',
  // either channel
  INVALID_VERSION: 'invalid-version',
  CURRENT_VERSION_INVALID: 'current-version-invalid',
  RESOLUTION_FAILED: 'resolution-failed',
};

/**
 * Where a candidate came from.
 */
export const CANDIDATE_SOURCE = {
  APT: 'apt',
  NPM_REGISTRY: 'npm-registry',
};

const PACKAGE_NAME = 'dashmate';

const APT_CACHE_PATH = '/usr/bin/apt-cache';
const DPKG_PATH = '/usr/bin/dpkg';
const DPKG_QUERY_PATH = '/usr/bin/dpkg-query';

/**
 * dpkg's own report of what the operator asked for: three characters, the first of which is
 * `h` when the package is held.
 */
// eslint-disable-next-line no-template-curly-in-string
const DPKG_STATUS_FORMAT = '-f=${db:Status-Abbrev}';

const DASH_APT_REPOSITORY = 'https://apt.services.dash.org/dashmate';

const NPM_DIST_TAG = 'latest';

const APT_CACHE_TIMEOUT_MS = 15000;
const DPKG_TIMEOUT_MS = 5000;
const NPM_CONFIG_TIMEOUT_MS = 5000;
const COMMAND_MAX_BUFFER = 1024 * 1024;

const REGISTRY_TIMEOUT_MS = 5000;

/**
 * Environment handed to every subprocess.
 *
 * An allowlist built from nothing, not a filtered copy of process.env. APT_CONFIG alone can
 * relocate the sources apt reads and switch on APT::Get::AllowUnauthenticated, which would
 * silently disable the signature verification this whole channel rests on; NODE_OPTIONS,
 * NODE_PATH and LD_* redirect a child into arbitrary code.
 */
const COMMAND_ENV = Object.freeze({
  PATH: '/usr/sbin:/usr/bin:/sbin:/bin',
  // apt localises its output, and both its output and its exit behaviour are parsed here
  LC_ALL: 'C',
  LANG: 'C',
  // apt must never try to open a dialog on a path that runs unattended
  DEBIAN_FRONTEND: 'noninteractive',
});

const execFileAsync = promisify(childProcess.execFile);

/**
 * Statuses the registry seam reports, so a caller can tell a rate limit from an unreachable
 * host without an exception carrying that meaning in a string.
 */
export const FETCH_STATUS = {
  OK: 'ok',
  HTTP_ERROR: 'http-error',
  NETWORK_ERROR: 'network-error',
  TOO_LARGE: 'too-large',
  MALFORMED: 'malformed',
};

/**
 * The options every subprocess is spawned with.
 *
 * Separate from the call so the guarantees can be asserted on their own: the environment is an
 * allowlist rather than an inherited one, there is no shell, and both the time and the output
 * are bounded.
 *
 * @param {number} timeout
 * @return {Object}
 */
export function commandOptions(timeout) {
  return {
    env: { ...COMMAND_ENV },
    timeout,
    maxBuffer: COMMAND_MAX_BUFFER,
    windowsHide: true,
  };
}

/**
 * @param {string} filePath
 * @return {Promise<boolean>}
 */
async function defaultPathExists(filePath) {
  try {
    await fsPromises.access(filePath, fsConstants.F_OK);

    return true;
  } catch {
    return false;
  }
}

/**
 * Run a command with an argv array and an allowlisted environment.
 *
 * execFile with an argv array, never exec and never shell: true, so nothing in a path, an
 * environment variable or a package version can become a shell token. Bounded in both time and
 * output, because this runs on paths an operator is waiting on.
 *
 * @param {string} file - absolute path to the executable
 * @param {string[]} args
 * @param {Object} [options]
 * @param {number} [options.timeout]
 * @param {Object|null} [options.env]
 * @param {function} [options.execFile] - injection seam for tests
 * @return {Promise<string>} stdout
 */
export async function defaultRunCommand(file, args, options = {}) {
  const {
    timeout = APT_CACHE_TIMEOUT_MS,
    env = null,
    cwd,
    execFile = execFileAsync,
  } = options;
  const spawnOptions = commandOptions(timeout);

  if (env !== null) {
    spawnOptions.env = { ...env };
  }

  if (cwd !== undefined) {
    spawnOptions.cwd = cwd;
  }

  const { stdout } = await execFile(file, args, spawnOptions);

  return stdout;
}

/**
 * Fetch JSON from the registry with a bounded response.
 *
 * @param {string} url
 * @return {Promise<{status: string, body?: Object, statusCode?: number, message?: string}>}
 */
export async function defaultFetchJson(url) {
  let response;

  try {
    response = await fetch(url, {
      headers: { accept: 'application/json' },
      signal: AbortSignal.timeout(REGISTRY_TIMEOUT_MS),
    });
  } catch (e) {
    return { status: FETCH_STATUS.NETWORK_ERROR, message: e?.message };
  }

  if (!response.ok) {
    // Until the body is cancelled the connection stays checked out of the pool
    response.body?.cancel().catch(() => {});

    return { status: FETCH_STATUS.HTTP_ERROR, statusCode: response.status };
  }

  const body = await readCappedBody(response);

  if (body.status === BODY_STATUS.TOO_LARGE) {
    return { status: FETCH_STATUS.TOO_LARGE };
  }

  if (body.status !== BODY_STATUS.OK) {
    return { status: FETCH_STATUS.MALFORMED, message: body.message };
  }

  try {
    return { status: FETCH_STATUS.OK, body: JSON.parse(body.text) };
  } catch (e) {
    return { status: FETCH_STATUS.MALFORMED, message: e?.message };
  }
}

/**
 * The one place a result is built.
 *
 * `installableVersion` is set only for a candidate that can be installed. On the apt path,
 * pass its exact `packageVersion` to the installer after checking that gate.
 * `candidateVersion` also reports non-actionable versions for display.
 *
 * @param {Object} base - method, currentVersion, updateInstructions and evidence of the resolution
 * @param {string} state
 * @param {string} reason
 * @param {string} message
 * @param {Object} [properties]
 * @return {UpdateCandidate}
 */
function result(base, state, reason, message, properties = {}) {
  const candidate = {
    state,
    reason,
    message,
    method: base.method,
    source: null,
    currentVersion: base.currentVersion,
    candidateVersion: null,
    packageVersion: null,
    prerelease: null,
    updateInstructions: base.updateInstructions,
    ...properties,
    details: {
      installMethodEvidence: base.installMethodEvidence,
      ...properties.details,
    },
  };

  return {
    ...candidate,
    installableVersion: state === CANDIDATE_STATE.UPDATE_AVAILABLE
      ? candidate.candidateVersion
      : null,
  };
}

/**
 * Describe the package manager's candidate using the application version.
 *
 * @param {Object} base
 * @param {string} candidateVersion - already validated
 * @param {number} ordering - candidate compared with installed
 * @param {Object} properties - source, packageVersion and details of the resolution
 * @return {UpdateCandidate}
 */
function describeCandidate(base, candidateVersion, ordering, properties) {
  const common = {
    ...properties,
    candidateVersion,
    prerelease: semver.prerelease(candidateVersion) !== null,
  };

  if (ordering > 0) {
    const isPrerelease = common.prerelease;

    return result(
      base,
      CANDIDATE_STATE.UPDATE_AVAILABLE,
      isPrerelease
        ? CANDIDATE_REASON.PRERELEASE_AVAILABLE
        : CANDIDATE_REASON.NEWER_VERSION_AVAILABLE,
      isPrerelease
        ? `dashmate ${candidateVersion} is available, this node runs ${base.currentVersion}. It is a prerelease`
        : `dashmate ${candidateVersion} is available, this node runs ${base.currentVersion}`,
      common,
    );
  }

  if (ordering === 0) {
    return result(
      base,
      CANDIDATE_STATE.UP_TO_DATE,
      CANDIDATE_REASON.ALREADY_CURRENT,
      `dashmate ${candidateVersion} is the version this channel offers`,
      common,
    );
  }

  return result(
    base,
    CANDIDATE_STATE.UP_TO_DATE,
    CANDIDATE_REASON.CANDIDATE_OLDER,
    `This channel offers dashmate ${candidateVersion}, which is older than the ${base.currentVersion} running here, so it is not an update`,
    common,
  );
}

/**
 * Read one field out of `apt-cache policy` output.
 *
 * @param {string} stdout
 * @param {string} field - Installed or Candidate
 * @return {string|null}
 */
function readPolicyField(stdout, field) {
  const line = stdout
    .split('\n')
    .find((candidate) => candidate.trim().startsWith(`${field}:`));

  if (line === undefined) {
    return null;
  }

  const value = line.trim().slice(`${field}:`.length).trim();

  return value.length === 0 ? null : value;
}

/**
 * Read the repository rows under the exact candidate in the version table.
 *
 * @param {string} stdout
 * @param {string} candidate
 * @return {string[]}
 */
function candidateSources(stdout, candidate) {
  const lines = stdout.split('\n');
  const versionTable = lines.findIndex((line) => line.trim() === 'Version table:');

  if (versionTable === -1) {
    return [];
  }

  const sources = [];
  let isCandidate = false;

  for (const line of lines.slice(versionTable + 1)) {
    if (/^\S/.test(line)) {
      break;
    }

    // apt indents version rows by five spaces, marking the installed version with "***".
    // A phased version can have a parenthetical suffix after the priority.
    const version = /^(?: {5}| \*\*\* )(\S+) -?\d+(?: \(.*\))?$/.exec(line);

    if (version !== null) {
      isCandidate = version[1] === candidate;
    } else if (isCandidate) {
      const source = /^ {7,}-?\d+\s+(\S+)/.exec(line)?.[1];

      if (source !== undefined && source !== '/var/lib/dpkg/status') {
        sources.push(source);
      }
    }
  }

  return sources;
}

/**
 * Whether one Debian version sorts above another, decided by dpkg.
 *
 * Debian ordering is not semver ordering and this module does not attempt it: `dpkg
 * --compare-versions` is the implementation of the rules, so the question is asked there. Both
 * arguments have already been validated as Debian versions, so nothing else can reach the argv.
 *
 * @param {function} runCommand
 * @param {string} greater
 * @param {string} lesser
 * @return {Promise<boolean|null>} null when dpkg could not answer
 */
async function isDebVersionGreater(runCommand, greater, lesser) {
  try {
    await runCommand(
      DPKG_PATH,
      ['--compare-versions', greater, 'gt', lesser],
      { timeout: DPKG_TIMEOUT_MS },
    );

    return true;
  } catch (e) {
    // dpkg exits 1 for "the comparison is false" and 2 for a problem, so only the first is an
    // answer. A missing dpkg lands here too.
    return e?.code === 1 ? false : null;
  }
}

/**
 * Whether the operator has pinned the package with `apt-mark hold`.
 *
 * A hold does not change what apt reports as the candidate, so without this a held host would
 * be told an update is available forever, and a consented install would exit 0 having kept the
 * package back.
 *
 * @param {function} runCommand
 * @return {Promise<boolean|null>} null when dpkg could not answer
 */
async function isPackageHeld(runCommand, strict = false) {
  try {
    const stdout = await runCommand(
      DPKG_QUERY_PATH,
      ['-W', DPKG_STATUS_FORMAT, PACKAGE_NAME],
      { timeout: DPKG_TIMEOUT_MS },
    );

    if (strict && (typeof stdout !== 'string' || !/^[ih]i$/.test(stdout.trim()))) {
      return null;
    }

    return typeof stdout === 'string' ? stdout.trim().startsWith('h') : null;
  } catch {
    return null;
  }
}

/**
 * Compare Debian versions before offering a package upgrade.
 *
 * @param {Object} base
 * @param {string} candidateVersion
 * @param {Object} properties
 * @param {function} runCommand
 * @return {Promise<UpdateCandidate>}
 */
async function compareAptCandidate(base, candidateVersion, properties, runCommand, knownNewer) {
  const { installedPackageVersion } = properties.details;
  const { packageVersion } = properties;
  const sameApplication = debVersionToApplicationVersion(installedPackageVersion) === candidateVersion;
  const common = { ...properties, candidateVersion, prerelease: semver.prerelease(candidateVersion) !== null };

  if (installedPackageVersion === packageVersion) {
    return describeCandidate(base, candidateVersion, 0, properties);
  }

  const isNewer = knownNewer ?? (installedPackageVersion === null
    ? null
    : await isDebVersionGreater(runCommand, packageVersion, installedPackageVersion));

  if (isNewer === null) {
    return result(
      base,
      CANDIDATE_STATE.UNKNOWN,
      CANDIDATE_REASON.PACKAGE_REBUILD_UNDETERMINED,
      `apt offers package ${packageVersion}, but its order against the installed package could not be determined`,
      common,
    );
  }

  if (!isNewer) {
    return describeCandidate(base, candidateVersion, sameApplication ? 0 : -1, properties);
  }

  if (sameApplication) {
    return result(
      base,
      CANDIDATE_STATE.UPDATE_AVAILABLE,
      CANDIDATE_REASON.PACKAGE_REBUILD_AVAILABLE,
      `apt offers package ${packageVersion}, a rebuild of dashmate ${candidateVersion} installed as ${installedPackageVersion}`,
      common,
    );
  }

  return describeCandidate(base, candidateVersion, 1, properties);
}

function readAptVersions(stdout) {
  const versions = [];
  const lines = stdout.split('\n');
  const start = lines.findIndex((line) => line.trim() === 'Version table:');
  if (start === -1) {
    return versions;
  }

  for (const line of lines.slice(start + 1)) {
    if (/^\S/.test(line)) {
      break;
    }
    const version = /^(?: {5}| \*\*\* )(\S+) (-?\d+)(?: \(.*\))?$/.exec(line);
    if (version) {
      versions.push({ packageVersion: version[1], priority: Number(version[2]), sources: [] });
    } else {
      const source = /^ {7,}(-?\d+)\s+(\S+)(?:\s+([^/\s]+)\/[^\s]+)?/.exec(line);
      if (source && source[2] !== '/var/lib/dpkg/status') {
        versions.at(-1)?.sources.push({ uri: source[2], suite: source[3], priority: Number(source[1]) });
      }
    }
  }
  return versions;
}

async function resolveAptPolicy(base, stdout, aptDetails, { runCommand, policy, prerelease, below, suites }) {
  const details = { ...aptDetails, newerOutsidePolicy: null };
  const versions = readAptVersions(stdout);
  const installed = versions.find((row) => row.packageVersion === details.installedPackageVersion);
  const cleanSources = ({ sources }) => sources.length > 0
    && sources.every(({ uri, priority, suite: rowSuite }) => uri === DASH_APT_REPOSITORY
      && priority > 0 && (!suites || suites.includes(rowSuite)));
  const properties = { source: CANDIDATE_SOURCE.APT, details };

  const unknown = (reason, message) => result(
    base,
    CANDIDATE_STATE.UNKNOWN,
    reason,
    message,
    properties,
  );

  const installedVersion = debVersionToApplicationVersion(details.installedPackageVersion);
  if (!installed || !installedVersion || !semver.eq(installedVersion, base.currentVersion)) {
    return unknown(
      CANDIDATE_REASON.APT_OUTPUT_MALFORMED,
      'apt did not report the installed Dashmate version and its pin priority',
    );
  }
  if (!versions.some(cleanSources)) {
    return unknown(
      CANDIDATE_REASON.APT_SOURCES_MISSING,
      "No Dashmate versions have an eligible source in Dash's apt repository",
    );
  }

  let selected;
  for (const row of versions) {
    const version = debVersionToApplicationVersion(row.packageVersion);
    if ((prerelease ? version !== prerelease : !isFinalRelease(version)) || semver.lt(version, base.currentVersion)
      || row.priority <= 0
      || row.priority < installed.priority || row.packageVersion === installed.packageVersion
      || !cleanSources(row)) {
      continue;
    }
    if (below && !(await isDebVersionGreater(runCommand, below, row.packageVersion))) { continue; }
    const newer = await isDebVersionGreater(runCommand, row.packageVersion, installed.packageVersion);
    if (newer === null) {
      return unknown(
        CANDIDATE_REASON.PACKAGE_REBUILD_UNDETERMINED,
        'Could not determine Debian package version order',
      );
    }
    if (!newer) {
      continue;
    }
    if (!prerelease && !isUpdateWithinScope(base.currentVersion, version, policy, true)) {
      if (details.newerOutsidePolicy === null || semver.gt(version, details.newerOutsidePolicy)) {
        details.newerOutsidePolicy = version;
      }
      continue;
    }

    if (!selected || row.priority > selected.priority) {
      selected = { ...row, version };
    } else if (row.priority === selected.priority) {
      const higher = await isDebVersionGreater(runCommand, row.packageVersion, selected.packageVersion);
      if (higher === null) {
        return unknown(
          CANDIDATE_REASON.PACKAGE_REBUILD_UNDETERMINED,
          'Could not determine Debian package version order',
        );
      }
      if (higher) {
        selected = { ...row, version };
      }
    }
  }

  if (!selected) {
    return describeCandidate(base, base.currentVersion, 0, properties);
  }

  details.held = await isPackageHeld(runCommand, true);
  if (details.held !== false) {
    return unknown(CANDIDATE_REASON.PACKAGE_HELD, details.held
      ? 'Dashmate is held by apt'
      : 'Could not determine whether Dashmate is held by apt');
  }

  return compareAptCandidate(base, selected.version, {
    ...properties, packageVersion: selected.packageVersion,
  }, runCommand, true);
}

/**
 * Ask apt which version it would install.
 *
 * @param {Object} base
 * @param {Object} options
 * @return {Promise<UpdateCandidate>}
 */
async function resolveFromApt(base, { runCommand, policy, prerelease, below, suites }) {
  const details = {
    installedPackageVersion: null,
    // set when apt reported an Installed field that is not a package version, since that field
    // is what a rebuild is detected against and losing it silently would hide the detection
    installedPackageVersionReported: null,
    held: null,
  };

  let stdout;

  try {
    stdout = await runCommand(
      APT_CACHE_PATH,
      ['policy', PACKAGE_NAME],
      { timeout: APT_CACHE_TIMEOUT_MS },
    );
  } catch (e) {
    if (e?.code === 'ENOENT') {
      return result(
        base,
        CANDIDATE_STATE.UNKNOWN,
        CANDIDATE_REASON.APT_MISSING,
        `${APT_CACHE_PATH} is not installed, so this host has no apt to ask`,
        { source: CANDIDATE_SOURCE.APT, details },
      );
    }

    return result(
      base,
      CANDIDATE_STATE.UNKNOWN,
      CANDIDATE_REASON.APT_FAILED,
      `Could not ask apt which version it would install: ${sanitizeForLog(e?.message)}`,
      { source: CANDIDATE_SOURCE.APT, details },
    );
  }

  if (typeof stdout !== 'string' || stdout.trim().length === 0) {
    return result(
      base,
      CANDIDATE_STATE.UNKNOWN,
      CANDIDATE_REASON.APT_NO_CANDIDATE,
      `apt knows no ${PACKAGE_NAME} package`,
      { source: CANDIDATE_SOURCE.APT, details },
    );
  }

  const installedField = readPolicyField(stdout, 'Installed');

  if (installedField !== null && DEB_VERSION_REGEX.test(installedField)) {
    details.installedPackageVersion = installedField;
  } else if (installedField !== null && installedField !== '(none)') {
    details.installedPackageVersionReported = sanitizeForLog(installedField);
  }

  if (policy !== undefined) {
    return resolveAptPolicy(base, stdout, details, { runCommand, policy, prerelease, below, suites });
  }

  const candidateField = readPolicyField(stdout, 'Candidate');

  if (candidateField === null) {
    return result(
      base,
      CANDIDATE_STATE.UNKNOWN,
      CANDIDATE_REASON.APT_OUTPUT_MALFORMED,
      `apt-cache policy reported no candidate line for ${PACKAGE_NAME}`,
      { source: CANDIDATE_SOURCE.APT, details },
    );
  }

  // apt says "(none)" when the package is known but no configured source offers it, which is
  // what a host sees between a release being announced and the pool serving its architecture.
  if (candidateField === '(none)') {
    return result(
      base,
      CANDIDATE_STATE.UNKNOWN,
      CANDIDATE_REASON.APT_NO_CANDIDATE,
      `apt has no candidate version of ${PACKAGE_NAME}`,
      { source: CANDIDATE_SOURCE.APT, details },
    );
  }

  if (!DEB_VERSION_REGEX.test(candidateField)) {
    return result(
      base,
      CANDIDATE_STATE.UNKNOWN,
      CANDIDATE_REASON.APT_OUTPUT_MALFORMED,
      `apt-cache policy reported "${sanitizeForLog(candidateField)}" where a package version was expected`,
      { source: CANDIDATE_SOURCE.APT, details },
    );
  }

  const sources = candidateSources(stdout, candidateField);

  if (!sources.includes(DASH_APT_REPOSITORY)) {
    return result(
      base,
      CANDIDATE_STATE.UNKNOWN,
      CANDIDATE_REASON.APT_SOURCES_MISSING,
      "Dash's apt repository is not enabled on this host",
      { source: CANDIDATE_SOURCE.APT, details },
    );
  }

  if (sources.some((source) => source !== DASH_APT_REPOSITORY)) {
    return result(
      base,
      CANDIDATE_STATE.UNKNOWN,
      CANDIDATE_REASON.APT_AMBIGUOUS_SOURCE,
      'More than one repository offers the selected dashmate package version',
      { source: CANDIDATE_SOURCE.APT, details },
    );
  }

  const properties = {
    source: CANDIDATE_SOURCE.APT,
    packageVersion: candidateField,
    details,
  };

  const candidateVersion = debVersionToApplicationVersion(candidateField);

  if (candidateVersion === null) {
    return result(
      base,
      CANDIDATE_STATE.UNKNOWN,
      CANDIDATE_REASON.DEB_VERSION_UNMAPPABLE,
      `apt offers package version ${candidateField}, which does not carry an application version this dashmate can compare`,
      properties,
    );
  }

  const candidate = await compareAptCandidate(base, candidateVersion, properties, runCommand);

  if (candidate.state !== CANDIDATE_STATE.UPDATE_AVAILABLE) {
    return candidate;
  }

  // Only asked when there is something to hold back, so a host with nothing to install pays
  // one child process rather than two
  details.held = await isPackageHeld(runCommand);

  if (details.held !== true) {
    return candidate;
  }

  // A hold is the operator saying "not this host". Reported as unknown rather than up to date,
  // because a newer version does exist, and not as an update, because nothing may act on it:
  // apt would keep the package back and exit 0, which reads as a successful upgrade.
  return result(
    base,
    CANDIDATE_STATE.UNKNOWN,
    CANDIDATE_REASON.PACKAGE_HELD,
    `apt offers ${candidateField} but ${PACKAGE_NAME} is held, so it will not be installed until the hold is removed`,
    { ...properties, candidateVersion, prerelease: candidate.prerelease },
  );
}

/**
 * Resolve the registry URL to forward unchanged to the installer.
 *
 * Explicit caller overrides and `npm_config_registry` take precedence over npmrc, matching npm's
 * own config order. Otherwise the detected npm executable is asked for its effective global
 * registry in the same sanitized environment that installation uses, so a mirror configured only
 * in user or global npmrc is honored instead of silently overridden with public npm.
 *
 * @param {Object} options
 * @param {string|null} options.explicitUrl
 * @param {NodeJS.ProcessEnv} options.env
 * @param {string} options.npmGlobalPrefix
 * @param {string} options.nodeExecPath
 * @param {function} options.runCommand
 * @param {function} options.pathExists
 * @return {Promise<{url: string|null, source: string, reason: string|null, ignored: string|null}>}
 */
async function resolveRegistryUrl({
  explicitUrl,
  env,
  npmGlobalPrefix,
  nodeExecPath,
  runCommand,
  pathExists,
  npmEnv,
}) {
  if (explicitUrl !== null) {
    const url = normalizeNpmRegistry(explicitUrl);

    return {
      url,
      source: 'caller',
      reason: url === null ? CANDIDATE_REASON.REGISTRY_INVALID : null,
      ignored: url === null ? 'invalid-registry-url' : null,
    };
  }

  const configured = env?.npm_config_registry ?? env?.NPM_CONFIG_REGISTRY;

  if (configured !== undefined && configured !== '') {
    const url = normalizeNpmRegistry(configured);

    return {
      url,
      source: 'environment',
      reason: url === null ? CANDIDATE_REASON.REGISTRY_INVALID : null,
      ignored: url === null ? 'invalid-registry-url' : null,
    };
  }

  if (!isUsableAbsolutePath(nodeExecPath)) {
    return {
      url: null,
      source: 'npm-config',
      reason: CANDIDATE_REASON.REGISTRY_CONFIG_UNREADABLE,
      ignored: 'npm-config-unreadable',
    };
  }

  const npmPath = await locateNpmExecutable({ npmGlobalPrefix, nodeExecPath, pathExists });

  if (npmPath === null) {
    return {
      url: null,
      source: 'npm-config',
      reason: CANDIDATE_REASON.REGISTRY_CONFIG_UNREADABLE,
      ignored: 'npm-config-unreadable',
    };
  }

  let stdout;

  try {
    stdout = await runCommand(
      npmPath,
      ['config', 'get', 'registry', '--global', '--prefix', npmGlobalPrefix],
      {
        timeout: NPM_CONFIG_TIMEOUT_MS,
        env: npmEnv ?? buildNpmEnv(env, nodeExecPath),
      },
    );
  } catch {
    return {
      url: null,
      source: 'npm-config',
      reason: CANDIDATE_REASON.REGISTRY_CONFIG_UNREADABLE,
      ignored: 'npm-config-unreadable',
    };
  }

  if (typeof stdout !== 'string') {
    return {
      url: null,
      source: 'npm-config',
      reason: CANDIDATE_REASON.REGISTRY_CONFIG_UNREADABLE,
      ignored: 'npm-config-unreadable',
    };
  }

  const url = normalizeNpmRegistry(stdout.trim());

  return {
    url,
    source: 'npm-config',
    reason: url === null ? CANDIDATE_REASON.REGISTRY_INVALID : null,
    ignored: url === null ? 'invalid-registry-url' : null,
  };
}

/**
 * Whether a detection that produced no usable channel did so because the signals disagreed.
 *
 * A source checkout has no channel and nothing is wrong; two bin wrappers claiming the same
 * process, or a deb layout dpkg does not own, mean the host has more than one dashmate or one
 * that is not what it appears to be. A caller acting on non-interactive consent must be able to
 * refuse the second case while merely printing instructions for the first.
 *
 * @param {Object} [evidence] - as reported by detectInstallMethod
 * @return {boolean}
 */
function isAmbiguousDetection(evidence) {
  if (evidence === undefined || evidence === null) {
    return false;
  }

  return (evidence.hasBinPathEnv === true && evidence.hasUpdateInstructionsEnv === true)
    || evidence.debPackageConfirmed === false
    || (evidence.hasUpdateInstructionsEnv === true && evidence.debPackageConfirmed !== true);
}

async function resolveNpmPolicy(base, {
  policy, npmEnv, npmGlobalPrefix, nodeExecPath, runCommand, pathExists, details: npmDetails,
}) {
  const details = { ...npmDetails };
  const properties = { source: CANDIDATE_SOURCE.NPM_REGISTRY, details };
  const unknown = (reason, message) => result(
    base,
    CANDIDATE_STATE.UNKNOWN,
    reason,
    message,
    properties,
  );
  const npmPath = isUsableAbsolutePath(nodeExecPath)
    ? await locateNpmExecutable({ npmGlobalPrefix, nodeExecPath, pathExists }) : null;
  if (npmPath === null) {
    return unknown(CANDIDATE_REASON.REGISTRY_CONFIG_UNREADABLE, 'Could not locate npm');
  }

  let stdout;
  // npm caches registry responses even for read-only commands. Keep those
  // writes out of the operator's home, including during a dry run.
  const cache = await fsPromises.mkdtemp(path.join(os.tmpdir(), 'dashmate-npm-'));
  try {
    stdout = await runCommand(npmPath, [
      'view', PACKAGE_NAME, 'versions', '--json', '--registry', details.registryUrl,
    ], { timeout: 15000, cwd: '/', env: { ...npmEnv, npm_config_cache: cache } });
  } catch (error) {
    return unknown(
      CANDIDATE_REASON.REGISTRY_ERROR,
      `Could not read Dashmate versions from npm: ${sanitizeForLog(error?.message)}`,
    );
  } finally {
    await fsPromises.rm(cache, { recursive: true, force: true });
  }

  let versions;
  try {
    versions = JSON.parse(stdout);
  } catch {
    versions = null;
  }
  if (!Array.isArray(versions) || versions.some((version) => parseVersion(version) === null)) {
    return unknown(
      CANDIDATE_REASON.REGISTRY_RESPONSE_MALFORMED,
      'npm did not report an array of valid Dashmate versions',
    );
  }

  const current = semver.parse(base.currentVersion);
  const available = versions.filter((version) => isFinalRelease(version) && semver.gt(version, current))
    .sort(semver.rcompare);
  const selected = available.find((version) => isUpdateWithinScope(current, version, policy));
  details.newerOutsidePolicy = available.find((version) => !isUpdateWithinScope(current, version, policy)) ?? null;

  return describeCandidate(base, parseVersion(selected) ?? base.currentVersion, selected ? 1 : 0, {
    ...properties, packageVersion: selected ?? null,
  });
}

/**
 * Ask the npm registry which version the dist-tag points at.
 *
 * The registry is queried for the tag rather than the whole packument: the tag is what
 * `npm install -g dashmate@latest` resolves, so it is the same answer the upgrade would get.
 *
 * @param {Object} base
 * @param {Object} options
 * @return {Promise<UpdateCandidate>}
 */
async function resolveFromNpmRegistry(base, options) {
  const {
    fetchJson,
    registryUrl,
    distTag,
    env,
    npmGlobalPrefix,
    nodeExecPath,
    runCommand,
    pathExists,
  } = options;

  const npmEnv = options.policy === undefined || !isUsableAbsolutePath(nodeExecPath)
    ? undefined : {
      ...buildNpmEnv(env, nodeExecPath),
      npm_config_logs_max: '0',
      npm_config_update_notifier: 'false',
    };
  const registry = await resolveRegistryUrl({
    explicitUrl: registryUrl,
    env,
    npmEnv,
    npmGlobalPrefix,
    nodeExecPath,
    runCommand,
    pathExists,
  });

  const details = {
    registryUrl: registry.url,
    registryUrlSource: registry.source,
    registryUrlIgnored: registry.ignored,
    distTag,
  };

  if (registry.url === null) {
    const message = registry.reason === CANDIDATE_REASON.REGISTRY_CONFIG_UNREADABLE
      ? 'Could not read the configured npm registry for this installation'
      : 'The configured npm registry must be an HTTPS URL without credentials, a query, or a fragment';

    return result(
      base,
      CANDIDATE_STATE.UNKNOWN,
      registry.reason,
      message,
      { source: CANDIDATE_SOURCE.NPM_REGISTRY, details },
    );
  }

  if (options.policy !== undefined) {
    return resolveNpmPolicy(base, { ...options, npmEnv, details });
  }

  const response = await fetchJson(`${registry.url}${PACKAGE_NAME}/${distTag}`);

  if (response?.status !== FETCH_STATUS.OK) {
    if (response?.status === FETCH_STATUS.NETWORK_ERROR) {
      return result(
        base,
        CANDIDATE_STATE.UNKNOWN,
        CANDIDATE_REASON.REGISTRY_UNREACHABLE,
        `Could not reach the npm registry: ${sanitizeForLog(response.message)}`,
        { source: CANDIDATE_SOURCE.NPM_REGISTRY, details },
      );
    }

    if (response?.status === FETCH_STATUS.HTTP_ERROR) {
      // Three answers with three consequences: a rate limit resolves itself and a caller
      // caching negative results should retry sooner; a 404 means this registry does not carry
      // the package or the tag yet, which is what an npm operator sees in the window between a
      // GitHub release and the publish; anything else is a fault.
      const byStatus = {
        429: [
          CANDIDATE_REASON.REGISTRY_RATE_LIMITED,
          'The npm registry rate-limited this host, so the latest version is not known right now',
        ],
        404: [
          CANDIDATE_REASON.REGISTRY_PACKAGE_MISSING,
          `${registry.url} does not carry ${PACKAGE_NAME}@${distTag} yet`,
        ],
      };

      const [reason, message] = byStatus[response.statusCode] ?? [
        CANDIDATE_REASON.REGISTRY_ERROR,
        `The npm registry answered with status ${response.statusCode}`,
      ];

      return result(
        base,
        CANDIDATE_STATE.UNKNOWN,
        reason,
        message,
        { source: CANDIDATE_SOURCE.NPM_REGISTRY, details },
      );
    }

    if (response?.status === FETCH_STATUS.TOO_LARGE) {
      // Worth its own reason: the registry's answer for one version is a small document, so an
      // oversized one is a more suspicious event than a truncated or unparsable one.
      return result(
        base,
        CANDIDATE_STATE.UNKNOWN,
        CANDIDATE_REASON.REGISTRY_RESPONSE_TOO_LARGE,
        'The npm registry answered with a document too large to be a version manifest',
        { source: CANDIDATE_SOURCE.NPM_REGISTRY, details },
      );
    }

    return result(
      base,
      CANDIDATE_STATE.UNKNOWN,
      CANDIDATE_REASON.REGISTRY_RESPONSE_MALFORMED,
      `The npm registry did not answer with a usable document${response?.message ? `: ${sanitizeForLog(response.message)}` : ''}`,
      { source: CANDIDATE_SOURCE.NPM_REGISTRY, details },
    );
  }

  const manifest = response.body;

  // The document is addressed by package name, so one naming a different package means the
  // answer is about something else entirely
  if (manifest === null || typeof manifest !== 'object'
    || (manifest.name !== undefined && manifest.name !== PACKAGE_NAME)) {
    return result(
      base,
      CANDIDATE_STATE.UNKNOWN,
      CANDIDATE_REASON.REGISTRY_RESPONSE_MALFORMED,
      `The npm registry answered with a document that does not describe ${PACKAGE_NAME}`,
      { source: CANDIDATE_SOURCE.NPM_REGISTRY, details },
    );
  }

  const rawVersion = manifest.version;
  const candidateVersion = parseVersion(rawVersion);

  // Everything a registry can put in this field that is not a version is refused here, at the
  // boundary. Downstream this string becomes `dashmate@<version>` on an npm command line,
  // where a specifier such as git+https://…, file:…, a .tgz URL or an npm: alias installs code
  // of the responder's choosing.
  if (candidateVersion === null) {
    return result(
      base,
      CANDIDATE_STATE.UNKNOWN,
      CANDIDATE_REASON.INVALID_VERSION,
      `The npm registry reported "${sanitizeForLog(rawVersion)}" where a version was expected`,
      { source: CANDIDATE_SOURCE.NPM_REGISTRY, details },
    );
  }

  return describeCandidate(base, candidateVersion, semver.compare(candidateVersion, base.currentVersion), {
    source: CANDIDATE_SOURCE.NPM_REGISTRY,
    packageVersion: rawVersion,
    details,
  });
}

/**
 * Resolve which version the channel that installed this dashmate would install next.
 *
 * @typedef {Object} UpdateCandidate
 * @property {string} state - one of CANDIDATE_STATE; unknown is never "no update available"
 * @property {string} reason - one of CANDIDATE_REASON
 * @property {string} message - operator-readable explanation
 * @property {string} method - install method the candidate was resolved for
 * @property {string|null} source - one of CANDIDATE_SOURCE, when a channel was asked
 * @property {string} currentVersion - the version running now
 * @property {string|null} candidateVersion - validated application version the channel offers,
 *   for display; it is populated on states that must not be acted on, such as a downgrade
 * @property {string|null} installableVersion - application version, only for update-available
 * @property {string|null} packageVersion - use the exact Debian version here for apt installs
 *   only when installableVersion is present
 * @property {boolean|null} prerelease - whether the candidate is a prerelease
 * @property {string} updateInstructions - how this channel is upgraded by hand
 * @property {Object} details - what the channel reported, for diagnostics
 *
 * @param {Object} [options] - injection seams for tests; production callers pass nothing
 * @param {InstallMethodDetection} [options.installMethod] - a detection already taken
 * @param {string} [options.currentVersion]
 * @param {string} [options.platform]
 * @param {NodeJS.ProcessEnv} [options.env]
 * @param {string} [options.nodeExecPath]
 * @param {function(string, string[], Object=): Promise<string>} [options.runCommand]
 * @param {function(string): Promise<boolean>} [options.pathExists]
 * @param {function(string): Promise<Object>} [options.fetchJson]
 * @param {function(Object): Promise<InstallMethodDetection>} [options.detect]
 * @param {string} [options.registryUrl] - overrides both the environment and npm config
 * @param {string} [options.distTag]
 * @return {Promise<UpdateCandidate>}
 */
export default async function resolveUpdateCandidate(options = {}) {
  // Enough of a result to answer with even if reading the options themselves fails, which is
  // what makes the never-throws property hold for every input rather than for well-formed ones
  const base = {
    method: INSTALL_METHODS.UNKNOWN,
    currentVersion: DASHMATE_VERSION,
    updateInstructions: '',
    installMethodEvidence: null,
  };

  try {
    const {
      currentVersion = DASHMATE_VERSION,
      platform = process.platform,
      env = process.env,
      nodeExecPath = process.execPath,
      runCommand = defaultRunCommand,
      pathExists = defaultPathExists,
      fetchJson = defaultFetchJson,
      detect = detectInstallMethod,
      registryUrl = null,
      distTag = NPM_DIST_TAG,
      policy, prerelease, below, suites,
    } = options;

    base.currentVersion = currentVersion;

    // A caller that has already detected passes the detection in: detection costs a dpkg
    // probe, and running it twice would also allow the two answers to disagree.
    const installMethod = options.installMethod ?? await detect({ platform, env });

    base.method = installMethod.method;
    base.updateInstructions = installMethod.updateInstructions;
    // Carried through so a caller can tell an install with no channel from one whose signals
    // contradict each other, and report which installation it decided about
    base.installMethodEvidence = installMethod.evidence ?? null;

    // Refusing a downgrade means comparing against the running version, so an unreadable
    // running version leaves nothing to compare against. It cannot be assumed to be old.
    if (parseVersion(currentVersion) === null) {
      return result(
        base,
        CANDIDATE_STATE.UNKNOWN,
        CANDIDATE_REASON.CURRENT_VERSION_INVALID,
        `This dashmate reports version "${sanitizeForLog(currentVersion)}", which cannot be compared with a released version`,
        {},
      );
    }

    if (policy !== undefined && !UPDATE_SCOPES.includes(policy)) {
      throw new Error('Invalid automatic update policy');
    }

    if (installMethod.method === INSTALL_METHODS.DEB) {
      // Every deb probe below is a POSIX absolute path, and a deb install cannot exist
      // elsewhere, but the guard keeps a mis-detection from spawning nonsense
      if (platform !== 'linux') {
        return result(
          base,
          CANDIDATE_STATE.UNKNOWN,
          CANDIDATE_REASON.UNSUPPORTED_PLATFORM,
          `A deb install cannot be resolved on ${platform}`,
          {},
        );
      }

      return await resolveFromApt(base, { runCommand, policy, prerelease, below, suites });
    }

    if (installMethod.method === INSTALL_METHODS.NPM) {
      if (!isUsableAbsolutePath(installMethod.evidence?.npmGlobalPrefix)) {
        return result(
          base,
          CANDIDATE_STATE.UNKNOWN,
          CANDIDATE_REASON.UNSUPPORTED_INSTALL_METHOD,
          'No global npm prefix was detected for this dashmate installation',
          { updateInstructions: 'Update this copy of Dashmate through the package manager that installed it' },
        );
      }

      return await resolveFromNpmRegistry(base, {
        fetchJson,
        policy,
        registryUrl,
        distTag,
        env,
        npmGlobalPrefix: installMethod.evidence.npmGlobalPrefix,
        nodeExecPath,
        runCommand,
        pathExists,
      });
    }

    // Two different situations, and a caller acting on non-interactive consent must treat them
    // differently: a tarball, a pkg or a source checkout simply has no channel to ask, while
    // contradictory detection signals mean the host may hold more than one dashmate and an
    // upgrade could patch the one that is not running.
    if (isAmbiguousDetection(installMethod.evidence)) {
      return result(
        base,
        CANDIDATE_STATE.UNKNOWN,
        CANDIDATE_REASON.AMBIGUOUS_INSTALL_METHOD,
        `How this dashmate was installed could not be established: ${sanitizeForLog(installMethod.evidence?.reason)}`,
        {},
      );
    }

    // Whatever version exists elsewhere is not a version *this* installation would receive.
    // Saying so is the honest answer, and the caller has the manual instructions.
    return result(
      base,
      CANDIDATE_STATE.UNKNOWN,
      CANDIDATE_REASON.UNSUPPORTED_INSTALL_METHOD,
      `This dashmate was not installed through a channel that can be queried (${installMethod.method})`,
      {},
    );
  } catch (e) {
    // Defence in depth: every branch above contains its own failures, and a version check must
    // never be the reason a command fails. Nothing here may assume it was handed an Error
    // either — a rejected promise carries whatever the thrower chose, including null.
    return result(
      base,
      CANDIDATE_STATE.UNKNOWN,
      CANDIDATE_REASON.RESOLUTION_FAILED,
      `Could not resolve an update candidate: ${sanitizeForLog(e?.message)}`,
      {},
    );
  }
}
