import childProcess from 'child_process';
import { promises as fsPromises, constants as fsConstants } from 'fs';
import path from 'path';
import { promisify } from 'util';
import semver from 'semver';

import AbstractError from '../errors/AbstractError.js';
import quoteShellArgument from '../util/quoteShellArgument.js';
import { UNPRINTABLE } from '../util/sanitizeRemoteText.js';
import { debVersionToApplicationVersion } from './debVersion.js';
import {
  buildNpmEnv,
  DEFAULT_NPM_REGISTRY,
  isUsableAbsolutePath,
  locateNpmExecutable,
  normalizeNpmRegistry,
} from './npmRegistry.js';
import { INSTALL_METHOD_DEB, INSTALL_METHOD_NPM } from './detectInstallMethod.js';

/**
 * Replacement of the dashmate package itself, through the package manager that installed it.
 *
 * These are the first subprocesses dashmate runs with root privileges, on hosts running
 * masternodes, so every input is treated as hostile and every invocation is built from
 * constants plus values that were re-validated here:
 *
 * - Subprocesses receive an argv array. No `exec`, no `shell`, no command string is ever
 *   assembled, so nothing in a version, a path or an environment variable can become a shell
 *   token.
 * - Absolute paths for every executable. A package manager resolved through PATH would turn a
 *   shadowing install into an execution primitive, which is the opposite of what an upgrade
 *   is for.
 * - An explicit environment allowlist rather than a filtered copy of the caller's environment.
 *   `APT_CONFIG` alone can relocate the sources file or set `APT::Get::AllowUnauthenticated`,
 *   which would silently disable the signature verification the whole update design rests on;
 *   `NODE_OPTIONS`, `NODE_PATH` and `LD_*` are code injection into anything we spawn. A
 *   denylist would have to be kept in step with every tool we call, so nothing is inherited.
 * - `sudo -n` for every privileged invocation. A sudo timestamp acquired before the run can
 *   expire while apt is downloading, and `-n` turns that into a loud failure instead of a
 *   password prompt hidden behind a progress renderer.
 *
 * This module decides nothing about *which* version to install. It is given one and installs
 * exactly that, after validating it again: this is the last place a value becomes an argv
 * token, and npm re-parses that token as a package specifier which also accepts
 * `git+https://`, `file:` and `npm:` aliases.
 *
 * It also does not activate the node. Migrating the config, pulling images and restarting
 * services happen afterwards, in the newly installed binary.
 *
 * Every failure is a `PackageUpgradeError` carrying the step it failed at, the package
 * manager's own output, and a `packageState` that is always one of PACKAGE_STATE. That field is
 * total on purpose: the caller decides from it whether to carry on, and an unrecognised value
 * landing on the optimistic branch would mean activating a node after a failed root-privileged
 * operation. A rejection from this module that is *not* a PackageUpgradeError is a bug, and a
 * caller seeing one must treat it as PACKAGE_STATE.UNCERTAIN.
 *
 * Success is only ever returned after the installed version has been read back and compared
 * against the exact version that was approved: apt exits 0 for "0 upgraded" as readily as for a
 * real upgrade, so an exit code proves nothing on its own.
 */

const execFileAsync = promisify(childProcess.execFile);

const SUDO_PATH = '/usr/bin/sudo';
const ENV_PATH = '/usr/bin/env';
const APT_GET_PATH = '/usr/bin/apt-get';
const DPKG_PATH = '/usr/bin/dpkg';
const DPKG_QUERY_PATH = '/usr/bin/dpkg-query';

const PACKAGE_NAME = 'dashmate';

const APT_REFRESH_COMMAND = {
  file: APT_GET_PATH,
  args: ['update', '--error-on=any'],
};

/**
 * How long apt waits for the dpkg lock before giving up.
 *
 * unattended-upgrades holds that lock for as long as its own run takes. Without a wait, an
 * upgrade started while it is running fails instantly for a reason that has nothing to do with
 * dashmate.
 */
const DEFAULT_LOCK_TIMEOUT_SECONDS = 600;

/**
 * PATH handed to everything we spawn.
 *
 * Every executable we invoke is named by absolute path, so this exists for the children of
 * those processes: dpkg, and any maintainer script the package runs.
 */
const CHILD_PATH = '/usr/sbin:/usr/bin:/sbin:/bin';

/**
 * HOME for the privileged apt invocation.
 *
 * Fixed rather than inherited: maintainer scripts run as root, and handing them the invoking
 * operator's home directory lets an unprivileged dotfile influence a root process.
 */
const ROOT_HOME = '/root';

const QUICK_TIMEOUT_MS = 30000;
const APT_REFRESH_TIMEOUT_MS = 60000;
const VERSION_CHECK_TIMEOUT_MS = 60000;

/**
 * No timeout on the package manager itself.
 *
 * Killing apt part way through a dpkg transaction produces exactly the half-configured state
 * this module exists to avoid, and a download over a slow link is not a hang. The lock wait is
 * bounded separately, `DEBIAN_FRONTEND=noninteractive` and `--force-confold` remove the
 * invisible-prompt hang, and a caller that needs a bound can pass one.
 */
const DEFAULT_INSTALL_TIMEOUT_MS = 0;

const MAX_BUFFER = 8 * 1024 * 1024;

/**
 * How much package manager output is carried into an error message.
 *
 * The tail is kept, since that is where apt, dpkg and npm put the reason they failed.
 */
const MAX_REPORTED_OUTPUT = 4000;

/**
 * Accepted application version strings.
 *
 * Deliberately narrower than semver: no build metadata, no leading `v`, nothing that is not a
 * digit, a dot, a hyphen or an alphanumeric. Everything npm would otherwise accept as a
 * package specifier - a git URL, a tarball URL, a `file:` path, an `npm:` alias, a dist-tag -
 * fails this before it can reach an argv array.
 */
const VERSION_PATTERN = /^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/;

const MAX_VERSION_LENGTH = 64;

/**
 * Accepted Debian package version strings, per Debian policy's character set.
 */
const DEB_VERSION_PATTERN = /^(\d+:)?[A-Za-z0-9][A-Za-z0-9.+~:-]*$/;

/**
 * What sudo says when the operator may run the command but must prove who they are.
 */
const SUDO_NEEDS_PASSWORD_PATTERN = /password is required|a terminal is required|no askpass|no tty present/i;

/**
 * What sudo says when sudoers does not permit the command at all.
 */
const SUDO_REFUSED_PATTERN = /not allowed to execute|is not allowed to run|not in the sudoers file|may not run/i;

/**
 * What apt says when the transaction has unmet dependencies.
 */
const APT_UNMET_DEPENDENCY_PATTERN = /unmet dependencies|unable to correct problems|has no installation candidate|depends:/i;

const APT_LOCK_HELD_PATTERN = /could not get lock|unable to (?:acquire|lock)|is another process using it/i;

export const UPGRADE_STEP = {
  VALIDATE_INPUT: 'validate-input',
  ROOT_ACCESS: 'root-access',
  DPKG_AUDIT: 'dpkg-audit',
  QUERY_INSTALLED_VERSION: 'query-installed-version',
  APT_INSTALL: 'apt-install',
  VERIFY_INSTALLED_VERSION: 'verify-installed-version',
  LOCATE_NPM: 'locate-npm',
  NPM_INSTALL: 'npm-install',
  VERIFY_BINARY: 'verify-binary',
  UNEXPECTED: 'unexpected',
};

/**
 * What is known about the installed package.
 *
 * Total by construction: every rejection from this module carries one of these, because the
 * caller's next decision - activate the node, halt, or ask the operator to intervene - is taken
 * from it, and an unrecognised value would land on whichever branch the caller wrote first.
 *
 * `unchanged` is only used where nothing that could modify the package has run yet. Once a
 * package manager has started, neither apt nor npm is atomic - a dpkg unpack can fail part way
 * and `npm install -g` removes before it writes - so the honest answers are `intact` (the
 * installed dashmate was executed and works), `uncertain` (it was executed and did not work),
 * or `unverified` (there was no executable path to try, so nothing is claimed either way).
 * `unapproved` is its own state because it is the one failure where the binary really was
 * replaced: that node needs activation, unlike every other failure here.
 */
export const PACKAGE_STATE = {
  UPGRADED: 'upgraded',
  UNCHANGED: 'unchanged',
  INTACT: 'intact',
  UNVERIFIED: 'unverified',
  UNCERTAIN: 'uncertain',
  UNAPPROVED: 'unapproved',
};

export const ROOT_ACCESS = {
  ALREADY_ROOT: 'already-root',
  SUDO: 'sudo',
  NONE: 'none',
};

/**
 * @return {number|null}
 */
function readEuid() {
  return typeof process.geteuid === 'function' ? process.geteuid() : null;
}

export const PACKAGE_LAUNCH_REFUSED = 'PACKAGE_LAUNCH_REFUSED';

export class PackageUpgradeError extends AbstractError {
  /**
   * @param {Object} properties
   * @param {string} properties.step - one of UPGRADE_STEP
   * @param {string} properties.summary - what failed, in the operator's terms
   * @param {string} properties.packageState - one of PACKAGE_STATE
   * @param {string} [properties.output] - package manager output, already sanitized
   * @param {string[]} [properties.instructions] - exact commands for the operator
   * @param {number|null} [properties.exitCode]
   * @param {string|null} [properties.installedVersion] - version found installed after the
   *   failure, where it could be read
   * @param {string|null} [properties.elevation] - one of ROOT_ACCESS
   * @param {Array} [properties.commands] - every invocation made, in order
   */
  constructor({
    step,
    summary,
    packageState,
    output = '',
    instructions = [],
    exitCode = null,
    installedVersion = null,
    elevation = null,
    commands = [],
    code,
  }) {
    const sections = [summary];

    if (output.length > 0) {
      sections.push(`Output:\n${output}`);
    }

    if (instructions.length > 0) {
      sections.push(`Run by hand:\n${instructions.map((line) => `  ${line}`).join('\n')}`);
    }

    super(sections.join('\n\n'));

    if (code !== undefined) {
      this.code = code;
    }
    this.step = step;
    this.summary = summary;
    this.packageState = packageState;
    this.output = output;
    this.instructions = instructions;
    this.exitCode = exitCode;
    this.installedVersion = installedVersion;
    this.elevation = elevation;
    this.commands = commands;
  }
}

const ESCAPE_CHARACTER = String.fromCharCode(27);

/**
 * ANSI control sequences. Built from the escape character's code point rather than written as
 * an escape, so the pattern stays readable and the source stays free of control bytes.
 */
const ANSI_SEQUENCE_PATTERN = new RegExp(`${ESCAPE_CHARACTER}\\[[0-9;?]*[ -/]*[@-~]`, 'g');

/**
 * Remove anything that could rewrite the operator's terminal, and keep the tail.
 *
 * Package manager output ends up printed verbatim, and it is not all ours: a package name, a
 * repository description or a maintainer script can carry escape sequences.
 *
 * @param {...string} chunks
 * @return {string}
 */
function sanitizeOutput(...chunks) {
  const joined = chunks
    .filter((chunk) => typeof chunk === 'string' && chunk.length > 0)
    .join('\n');

  // Sequences first, so removing the escape character cannot leave a bare "[0m" behind
  const sanitized = joined.replace(ANSI_SEQUENCE_PATTERN, '')
    .replace(UNPRINTABLE, (character) => (character === '\t' || character === '\n' ? character : ''))
    .trim();

  if (sanitized.length <= MAX_REPORTED_OUTPUT) {
    return sanitized;
  }

  return `[truncated]\n${sanitized.slice(-MAX_REPORTED_OUTPUT)}`;
}

/**
 * @param {string[]} lines
 * @return {string[]}
 */
function dedupe(lines) {
  return [...new Set(lines)];
}

/**
 * @param {*} version
 * @return {boolean}
 */
function isValidVersion(version) {
  return typeof version === 'string'
    && version.length > 0
    && version.length <= MAX_VERSION_LENGTH
    && VERSION_PATTERN.test(version)
    && semver.valid(version) === version;
}

/**
 * @param {*} debVersion
 * @return {boolean}
 */
function isValidDebVersion(debVersion) {
  return typeof debVersion === 'string'
    && debVersion.length > 0
    && debVersion.length <= MAX_VERSION_LENGTH
    && DEB_VERSION_PATTERN.test(debVersion);
}

/**
 * Refuse anything that is not an absolute path or is not a plain string argument.
 *
 * A last barrier in front of the process boundary. Every caller below builds its argv from
 * constants, so this only ever fires on a programming mistake - which is exactly when it
 * matters, because the mistake would be a subprocess invocation nobody intended.
 *
 * Exported because it is part of what this module promises, not an implementation detail.
 *
 * @param {string} file
 * @param {string[]} args
 */
export function assertArgv(file, args) {
  if (typeof file !== 'string' || !path.isAbsolute(file)) {
    throw new TypeError(`Refusing to run "${file}": executables must be named by absolute path`);
  }

  if (!Array.isArray(args)
    || args.some((arg) => typeof arg !== 'string' || arg.search(UNPRINTABLE) !== -1)) {
    throw new TypeError(`Refusing to run ${file}: arguments must be plain single-line strings`);
  }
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
 * @param {string} filePath
 * @return {Promise<string>}
 */
function defaultReadFile(filePath) {
  return fsPromises.readFile(filePath, 'utf8');
}

/**
 * Run a command and describe how it ended, without throwing.
 *
 * `execFile` with an argv array and no shell. Every outcome - a non-zero exit, a signal, a
 * failure to spawn at all - is returned as data, so no decision below is taken on the shape of
 * an exception.
 *
 * @param {string} file
 * @param {string[]} args
 * @param {Object} options
 * @param {Object} options.env
 * @param {number} [options.timeout]
 * @return {Promise<CommandResult>}
 */
async function defaultRunCommand(file, args, { env, timeout = 0 }) {
  /**
   * @typedef {Object} CommandResult
   * @property {number|null} exitCode - null when the process never exited normally
   * @property {string} stdout
   * @property {string} stderr
   * @property {string|null} signal
   * @property {Error|null} spawnError - set when the process could not be started at all
   */
  try {
    const { stdout, stderr } = await execFileAsync(file, args, {
      env,
      timeout,
      maxBuffer: MAX_BUFFER,
      windowsHide: true,
    });

    return {
      exitCode: 0, stdout, stderr, signal: null, spawnError: null,
    };
  } catch (e) {
    const stdout = typeof e.stdout === 'string' ? e.stdout : '';
    const stderr = typeof e.stderr === 'string' ? e.stderr : '';

    if (typeof e.code === 'number') {
      return {
        exitCode: e.code, stdout, stderr, signal: null, spawnError: null,
      };
    }

    if (e.killed === true || typeof e.signal === 'string') {
      return {
        exitCode: null, stdout, stderr, signal: e.signal ?? null, spawnError: null,
      };
    }

    return {
      exitCode: null, stdout, stderr, signal: null, spawnError: e,
    };
  }
}

/**
 * @param {Error|null} error
 * @return {boolean}
 */
function isLaunchFailure(error) {
  return error?.code === 'ENOENT' || error?.code === 'EACCES';
}

/**
 * Drain transaction output while retaining only the end of each stream.
 *
 * @param {string} file
 * @param {string[]} args
 * @param {Object} options
 * @return {Promise<CommandResult>}
 */
function defaultRunTransaction(file, args, { env, timeout, onSpawn }) {
  return new Promise((resolve) => {
    const child = childProcess.spawn(file, args, {
      env,
      timeout,
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true,
    });

    let started = false;
    let spawnError = null;
    let ioError = null;
    let stdout = '';
    let stderr = '';
    const tail = (previous, chunk) => (previous + chunk).slice(-(MAX_REPORTED_OUTPUT + 1));

    child.once('spawn', () => {
      started = true;
      onSpawn?.();
    });
    child.on('error', (error) => {
      if (!started && isLaunchFailure(error)) {
        spawnError = error;
      } else {
        ioError = error;
      }
    });

    child.stdout.setEncoding('utf8').on('data', (chunk) => { stdout = tail(stdout, chunk); });
    child.stderr.setEncoding('utf8').on('data', (chunk) => { stderr = tail(stderr, chunk); });
    [child.stdout, child.stderr].forEach((stream) => stream.on('error', (error) => {
      ioError = error;
    }));

    child.once('close', (exitCode, signal) => resolve({
      exitCode: ioError !== null && exitCode === 0 ? null : exitCode,
      stdout,
      stderr,
      signal,
      spawnError,
      ioError,
    }));
  });
}

/**
 * Run a command attached to the operator's terminal.
 *
 * Only `sudo -v` uses this, and only outside a listr renderer: a spinner redrawing the line
 * garbles or swallows the password prompt, and an operator who cannot see what is being asked
 * types their password into whatever is listening.
 *
 * @param {string} file
 * @param {string[]} args
 * @param {Object} options
 * @param {Object} options.env
 * @return {Promise<CommandResult>}
 */
function defaultRunInteractiveCommand(file, args, { env }) {
  return new Promise((resolve) => {
    const child = childProcess.spawn(file, args, {
      env,
      stdio: 'inherit',
      windowsHide: true,
    });

    child.on('error', (e) => resolve({
      exitCode: null, stdout: '', stderr: '', signal: null, spawnError: e,
    }));

    child.on('close', (exitCode, signal) => resolve({
      exitCode, stdout: '', stderr: '', signal, spawnError: null,
    }));
  });
}

/**
 * @param {Object} env
 * @return {string|null}
 */
function homeFromEnv(env) {
  const home = env?.HOME;

  return isUsableAbsolutePath(home) ? home : null;
}

/**
 * Environment for the unprivileged probes: reading the dpkg database and running dashmate.
 *
 * The locale is pinned so parsed output does not change with the operator's language.
 *
 * @param {Object} env
 * @return {Object}
 */
function buildProbeEnv(env) {
  const home = homeFromEnv(env);

  return {
    PATH: CHILD_PATH,
    LANG: 'C',
    LC_ALL: 'C',
    ...(home === null ? {} : { HOME: home }),
  };
}

/**
 * Environment for apt and everything it runs.
 *
 * @return {Object}
 */
function buildAptEnv() {
  return {
    PATH: CHILD_PATH,
    HOME: ROOT_HOME,
    LANG: 'C',
    LC_ALL: 'C',
    // Maintainer scripts must never wait on a prompt nobody can see
    DEBIAN_FRONTEND: 'noninteractive',
  };
}

/**
 * The apt invocation, without any decision about how it becomes root.
 *
 * @param {Object} options
 * @param {number} options.lockTimeoutSeconds
 * @param {string} options.expectedDebVersion
 * @return {{file: string, args: string[]}}
 */
function buildAptInstallCommand({ lockTimeoutSeconds, expectedDebVersion }) {
  return {
    file: APT_GET_PATH,
    args: [
      'install',
      '--only-upgrade',
      // --only-upgrade means "the package must already be installed", not "touch nothing else":
      // resolution may still remove a conflicting package, and -y would approve that
      '--no-remove',
      '-y',
      // Wait for unattended-upgrades rather than failing the moment it holds the lock
      '-o', `DPkg::Lock::Timeout=${lockTimeoutSeconds}`,
      // A changed conffile must not stop and wait for an answer nobody can see
      '-o', 'Dpkg::Options::=--force-confold',
      // Install the exact version chosen after refreshing the package lists.
      `${PACKAGE_NAME}=${expectedDebVersion}`,
    ],
  };
}

/**
 * The command sudo is asked to run: apt, wrapped so its environment is ours.
 *
 * `env -i` rebuilds the environment from nothing rather than handing it to `execFile`, because
 * sudoers decides what survives sudo - a host configured with `!env_reset` or a generous
 * `env_keep` would otherwise let `APT_CONFIG` through from the caller, and that one variable
 * can disable the signature verification this design rests on.
 *
 * @param {Object} childEnv
 * @param {{file: string, args: string[]}} command
 * @return {{file: string, args: string[]}}
 */
function wrapInEnv(childEnv, command) {
  const envTokens = Object.entries(childEnv).map(([name, value]) => `${name}=${value}`);

  return {
    file: ENV_PATH,
    args: ['-i', ...envTokens, command.file, ...command.args],
  };
}

/**
 * @param {Object} rootAccess
 * @param {{file: string, args: string[]}} command
 * @return {{file: string, args: string[], env: Object}}
 */
function buildPrivilegedInvocation(rootAccess, command) {
  const env = buildAptEnv();
  const wrapped = wrapInEnv(env, command);

  if (rootAccess.elevation === ROOT_ACCESS.ALREADY_ROOT) {
    return { ...wrapped, env };
  }

  // -n prevents prompts if the sudo timestamp has expired since preflight.
  return { file: SUDO_PATH, args: ['-n', '--', wrapped.file, ...wrapped.args], env };
}

/**
 * @param {*} rootAccess
 * @return {boolean}
 */
function isValidRootAccess(rootAccess) {
  return rootAccess !== null
    && typeof rootAccess === 'object'
    && Object.values(ROOT_ACCESS).includes(rootAccess.elevation)
    && (rootAccess.euid === null || Number.isInteger(rootAccess.euid))
    && typeof rootAccess.authenticated === 'boolean'
    && Array.isArray(rootAccess.warnings)
    && rootAccess.warnings.every((warning) => typeof warning === 'string');
}

/**
 * Classify what sudo said about a command it would not run.
 *
 * The two answers call for completely different action - authenticate, or edit sudoers - and
 * they are indistinguishable by exit code.
 *
 * @param {string} output
 * @return {'password'|'refused'|'unknown'}
 */
function classifySudoRefusal(output) {
  if (SUDO_REFUSED_PATTERN.test(output)) {
    return 'refused';
  }

  if (SUDO_NEEDS_PASSWORD_PATTERN.test(output)) {
    return 'password';
  }

  return 'unknown';
}

/**
 * Apply comma-separated sudo `Options:` tokens to the current passwordless state.
 *
 * Later tokens override earlier ones, matching sudoers evaluation order.
 *
 * @param {string} text
 * @param {boolean} current
 * @return {boolean}
 */
function applySudoAuthOptions(text, current) {
  let passwordless = current;

  for (const token of text.split(',')) {
    const option = token.trim();

    if (option === '!authenticate') {
      passwordless = true;
    } else if (option === 'authenticate') {
      passwordless = false;
    }
  }

  return passwordless;
}

/**
 * Whether `sudo -n -l -l -- <command>` confirmed the matching rule requires no password.
 *
 * In sudo's long listing format, a rule carrying `NOPASSWD` (or `!authenticate`) prints an
 * `Options:` line before `Commands:`/`Matched:` whose effective authentication option is
 * `!authenticate`. Long option lists may wrap onto indented continuation lines when stdout is
 * not a TTY, and a later `Sudoers entry:` / `LDAP Role:` block overrides an earlier one.
 *
 * @param {string} stdout
 * @return {boolean}
 */
function isPasswordlessSudoListing(stdout) {
  if (typeof stdout !== 'string' || stdout.length === 0) {
    return false;
  }

  let passwordless = false;
  let inEntryHeader = true;
  let inOptions = false;

  for (const line of stdout.split('\n')) {
    if (/^\s*(?:Sudoers entry|LDAP Role):/.test(line)) {
      passwordless = false;
      inEntryHeader = true;
      inOptions = false;
    } else if (/^\s*(?:Commands|Matched):/.test(line)) {
      inEntryHeader = false;
      inOptions = false;
    } else if (inEntryHeader) {
      const optionsMatch = /^\s*Options:\s*(.*)$/.exec(line);

      if (optionsMatch !== null) {
        inOptions = true;
        passwordless = applySudoAuthOptions(optionsMatch[1], passwordless);
      } else if (inOptions) {
        if (line.trim().length === 0 || /^\s*[A-Za-z][A-Za-z0-9_-]*:/.test(line)) {
          inOptions = false;
        } else {
          passwordless = applySudoAuthOptions(line, passwordless);
        }
      }
    }
  }

  return passwordless;
}

/**
 * Commands for an operator who must run the package update by hand.
 *
 * @param {string|null} expectedDebVersion
 * @return {string[]}
 */
function aptManualInstructions(expectedDebVersion) {
  const target = isValidDebVersion(expectedDebVersion)
    ? `${PACKAGE_NAME}=${expectedDebVersion}`
    : PACKAGE_NAME;

  return ['sudo apt-get update', `sudo apt-get install --only-upgrade ${target}`];
}

/**
 * Obtain the root privileges the deb path needs, or explain why it cannot.
 *
 * Runs before anything is touched, so a host where root is unattainable is told so instead of
 * finding out half way through. Interactive authentication is opt-in and must be requested by a
 * caller that is not inside a listr renderer; the default is non-interactive, which can fail but
 * can never hang.
 *
 * Probe the exact refresh command and, when the candidate is known, the exact install
 * command. The actual sudo -n invocations enforce authentication again.
 *
 * @param {Object} [options]
 * @param {number|null} [options.euid]
 * @param {boolean} [options.interactive] - allow a password prompt
 * @param {boolean} [options.allowPrompt] - overrides interactive when supplied
 * @param {boolean} [options.isTTY]
 * @param {NodeJS.ProcessEnv} [options.env]
 * @param {number} [options.lockTimeoutSeconds]
 * @param {string} [options.expectedDebVersion]
 * @param {function} [options.runCommand]
 * @param {function} [options.runInteractiveCommand]
 * @param {function} [options.pathExists]
 * @return {Promise<RootAccess>}
 */
export async function ensureRootAccess(options = {}) {
  /**
   * @typedef {Object} RootAccess
   * @property {string} elevation - one of ROOT_ACCESS
   * @property {number|null} euid
   * @property {boolean} authenticated - root or sudo preflight passed
   * @property {string[]} warnings
   */
  const {
    euid = readEuid(),
    interactive = false,
    allowPrompt = interactive,
    isTTY = Boolean(process.stdin?.isTTY && process.stderr?.isTTY),
    env = process.env,
    lockTimeoutSeconds = DEFAULT_LOCK_TIMEOUT_SECONDS,
    expectedDebVersion = null,
    runCommand = defaultRunCommand,
    runInteractiveCommand = defaultRunInteractiveCommand,
    pathExists = defaultPathExists,
  } = options;

  if (euid === 0) {
    return {
      elevation: ROOT_ACCESS.ALREADY_ROOT,
      euid,
      authenticated: true,
      warnings: [],
    };
  }

  const probeEnv = buildProbeEnv(env);

  const fail = (summary) => new PackageUpgradeError({
    step: UPGRADE_STEP.ROOT_ACCESS,
    summary,
    packageState: PACKAGE_STATE.UNCHANGED,
    instructions: aptManualInstructions(expectedDebVersion),
    elevation: ROOT_ACCESS.SUDO,
  });

  if (!await pathExists(SUDO_PATH)) {
    throw fail(`Replacing the dashmate package needs root privileges and ${SUDO_PATH} is not installed.`);
  }

  const commands = [APT_REFRESH_COMMAND];

  if (expectedDebVersion !== null) {
    if (!isValidDebVersion(expectedDebVersion)
      || !Number.isInteger(lockTimeoutSeconds) || lockTimeoutSeconds < 0) {
      throw fail('Checking sudo for apt install needs a valid Debian version and dpkg lock timeout.');
    }

    commands.push(buildAptInstallCommand({ lockTimeoutSeconds, expectedDebVersion }));
  }

  const probeCommands = async () => {
    let allPasswordless = true;

    for (const command of commands) {
      const { file, args } = wrapInEnv(buildAptEnv(), command);
      // The probes run in order and stop at the first failure. `-l -l` prints the matching
      // sudoers rule options so explicitly passwordless APT rules do not trigger `sudo -v`.
      const probe = await runCommand(SUDO_PATH, ['-n', '-l', '-l', '--', file, ...args], {
        env: probeEnv,
        timeout: QUICK_TIMEOUT_MS,
      });

      if (probe.exitCode !== 0 || probe.spawnError !== null) {
        return { failure: probe, allPasswordless: false };
      }

      if (!isPasswordlessSudoListing(probe.stdout)) {
        allPasswordless = false;
      }
    }

    return { failure: null, allPasswordless };
  };

  const { failure: probe, allPasswordless } = await probeCommands();

  if (probe?.spawnError) {
    throw fail(`Could not run ${SUDO_PATH}: ${probe.spawnError.message}`);
  }

  if (probe !== null) {
    const output = sanitizeOutput(probe.stdout, probe.stderr);
    const refusal = classifySudoRefusal(output);

    if (refusal === 'refused') {
      throw fail(`The host sudoers policy does not permit this account to run the package upgrade.\n${output}`);
    }

    if (refusal === 'unknown') {
      throw fail(`sudo refused the pre-flight check for a reason dashmate does not recognise.\n${output}`);
    }

    if (!allowPrompt || !isTTY) {
      throw fail('Replacing the dashmate package needs root privileges, and sudo would ask for a password.'
        + ' This invocation has no terminal available for a password prompt.');
    }
  }

  // A permission listing may succeed without authenticating the requested command unless every
  // probed rule explicitly reported `!authenticate`.
  if (allowPrompt && isTTY && (probe !== null || !allPasswordless)) {
    const prompted = await runInteractiveCommand(SUDO_PATH, ['-v'], { env: probeEnv });

    // sudo -v has separate policy from sudo for a specific command. If listing the
    // command succeeded, its own sudo -n invocation can still authorize it.
    const validationRefused = prompted.exitCode === 1 && prompted.spawnError === null
      && prompted.signal === null;

    if (prompted.exitCode !== 0 && (probe !== null || !validationRefused)) {
      throw fail('sudo authentication failed or was cancelled.');
    }

    if (probe !== null && (await probeCommands()).failure !== null) {
      throw fail('sudo still requires authentication to run the upgrade.');
    }
  }

  return { elevation: ROOT_ACCESS.SUDO, euid, authenticated: true, warnings: [] };
}

/**
 * Refresh the lists after consent and before resolving the candidate to install.
 * The caller obtains root access first and resolves the candidate only on success.
 *
 * @param {Object} options
 * @param {RootAccess} options.rootAccess - from ensureRootAccess
 * @param {function} [options.runCommand]
 * @return {Promise<Object>} refreshed, or unknown with manual recovery instructions
 */
export async function refreshAptLists({ rootAccess, runCommand = defaultRunTransaction }) {
  const { file, args, env } = buildPrivilegedInvocation(rootAccess, APT_REFRESH_COMMAND);

  const unknown = (...output) => ({
    state: 'unknown',
    message: 'Could not refresh apt package lists',
    output: sanitizeOutput(...output),
    instructions: aptManualInstructions(null),
  });

  try {
    const refresh = await runCommand(file, args, { env, timeout: APT_REFRESH_TIMEOUT_MS });

    if (refresh.exitCode === 0 && !refresh.spawnError && !refresh.ioError) {
      return { state: 'refreshed' };
    }

    return unknown(
      refresh.stdout,
      refresh.stderr,
      refresh.spawnError?.message ?? refresh.ioError?.message ?? refresh.signal,
    );
  } catch (error) {
    return unknown(error?.message);
  }
}

/**
 * Run one command, recording it, so a failure can name what ran.
 *
 * @param {Object} context
 * @param {string} step
 * @param {Object} invocation
 * @param {function} [run]
 * @return {Promise<CommandResult>}
 */
async function runStep(context, step, {
  file, args, env, timeout = QUICK_TIMEOUT_MS,
}, run = context.runCommand) {
  assertArgv(file, args);

  const result = await run(file, args, { env, timeout });

  context.commands.push({
    step, file, args: [...args], exitCode: result.exitCode,
  });

  return result;
}

async function runInstall(context, step, invocation) {
  return runStep(context, step, invocation, async (file, args, options) => {
    const authorization = await context.authorizeBeforeLaunch?.();
    if (context.authorizeBeforeLaunch && !authorization) {
      throw new PackageUpgradeError({
        step,
        summary: 'The saved automatic update policy no longer authorizes this package.',
        packageState: PACKAGE_STATE.UNCHANGED,
        commands: context.commands,
        code: PACKAGE_LAUNCH_REFUSED,
      });
    }

    let releasing;
    const onSpawn = () => {
      if (authorization && !releasing) {
        // Start releasing immediately, but still wait for the installer and verify the package.
        releasing = (async () => authorization.release())().catch(() => {
          context.warnings.push('Could not release an automatic update config lease cleanly.');
        });
      }
    };

    try {
      authorization?.assertHeld();
      context.packageManagerRan = true;
      return await context.runTransaction(file, args, options, onSpawn);
    } finally {
      onSpawn();
      await releasing;
    }
  });
}

/**
 * Whether the installed dashmate still executes.
 *
 * Run after any package manager failure. apt is transactional per package, but a dpkg unpack
 * that failed part way leaves a half-configured package, and `npm install -g` is not atomic at
 * all: it removes before it writes. The difference between "your upgrade did not happen" and
 * "your dashmate is broken" is the difference between reading the message later and acting on
 * it now.
 *
 * The executable is named by the absolute path detection resolved, never through PATH. When
 * there is no such path the check is *not attempted*, which is a third answer: saying a package
 * may be broken because we had nowhere to look is how a benign failure becomes a
 * middle-of-the-night incident.
 *
 * @param {Object} context
 * @return {Promise<{attempted: boolean, ran: boolean, version: string|null, reason: string}>}
 */
async function verifyDashmateRuns(context) {
  const { binPath } = context;

  if (binPath === null) {
    return {
      attempted: false,
      ran: false,
      version: null,
      reason: 'the path of the installed dashmate executable is not known',
    };
  }

  const result = await runStep(context, UPGRADE_STEP.VERIFY_BINARY, {
    file: binPath,
    args: ['--version'],
    env: context.installMethod === INSTALL_METHOD_NPM
      ? buildNpmEnv(context.env, context.nodeExecPath)
      : context.probeEnv,
    timeout: VERSION_CHECK_TIMEOUT_MS,
  });

  if (result.spawnError !== null) {
    return {
      attempted: true,
      ran: false,
      version: null,
      reason: `${binPath} could not be executed: ${result.spawnError.message}`,
    };
  }

  if (result.exitCode !== 0) {
    return {
      attempted: true,
      ran: false,
      version: null,
      reason: `${binPath} --version exited with code ${result.exitCode}`,
    };
  }

  // oclif prints "dashmate/4.1.0 linux-x64 node-v20.11.0"
  const matched = `${result.stdout} ${result.stderr}`.match(/(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)/);

  return {
    attempted: true,
    ran: true,
    version: matched === null ? null : matched[1],
    reason: '',
  };
}

/**
 * Fail after the package manager has run, saying what is known about the package.
 *
 * @param {Object} context
 * @param {Object} failure
 * @return {Promise<never>}
 */
async function failAfterPackageManager(context, {
  step, summary, output = '', exitCode = null, instructions = [], installedVersion = null,
}) {
  const health = await verifyDashmateRuns(context);

  const common = {
    step,
    output,
    exitCode,
    installedVersion,
    elevation: context.elevation,
    commands: context.commands,
  };

  if (!health.attempted) {
    throw new PackageUpgradeError({
      ...common,
      summary: `${summary}\nWhether the installed dashmate still works was not checked, because ${health.reason}.`,
      packageState: PACKAGE_STATE.UNVERIFIED,
      instructions: dedupe([`${PACKAGE_NAME} --version`, ...instructions]),
    });
  }

  if (health.ran) {
    throw new PackageUpgradeError({
      ...common,
      summary: `${summary}\nThe installed dashmate still runs${health.version === null ? '' : ` and reports ${health.version}`}.`,
      packageState: PACKAGE_STATE.INTACT,
      installedVersion: installedVersion ?? health.version,
      instructions: dedupe(instructions),
    });
  }

  throw new PackageUpgradeError({
    ...common,
    summary: `${summary}\nThe installed dashmate could not be verified to work: ${health.reason}. The package is in an uncertain state.`,
    packageState: PACKAGE_STATE.UNCERTAIN,
    instructions: dedupe([...context.recoveryInstructions, ...instructions]),
  });
}

/**
 * Read the version dpkg records for the package.
 *
 * @param {Object} context
 * @return {Promise<{version: string|null, result: CommandResult}>}
 */
async function queryInstalledDebVersion(context) {
  const result = await runStep(context, UPGRADE_STEP.QUERY_INSTALLED_VERSION, {
    file: DPKG_QUERY_PATH,
    // A dpkg-query format string, not a shell expansion and not a template literal:
    // dpkg-query substitutes it itself, and nothing here ever reaches a shell
    // eslint-disable-next-line no-template-curly-in-string
    args: ['-W', '-f=${Version}', PACKAGE_NAME],
    env: context.probeEnv,
    timeout: QUICK_TIMEOUT_MS,
  });

  if (result.spawnError !== null || result.exitCode !== 0) {
    return { version: null, result };
  }

  const version = result.stdout.trim();

  return { version: isValidDebVersion(version) ? version : null, result };
}

/**
 * @param {Object} context
 * @param {number} exitCode
 * @param {string} output
 * @return {string}
 */
function describeAptFailure(context, exitCode, output) {
  const refusal = classifySudoRefusal(output);

  if (refusal === 'refused') {
    return "sudo refused to run the package upgrade under this host's sudoers policy.";
  }

  if (refusal === 'password') {
    return 'sudo asked for a password during the upgrade. The authentication taken before the upgrade started'
      + ' has expired, and nothing here can prompt for another one from inside a progress renderer.';
  }

  if (APT_LOCK_HELD_PATTERN.test(output)) {
    return `apt-get gave up waiting ${context.lockTimeoutSeconds}s for the dpkg lock.`
      + ' Another package manager - usually unattended-upgrades - is still holding it.';
  }

  if (APT_UNMET_DEPENDENCY_PATTERN.test(output)) {
    return `apt-get could not resolve package dependencies (exit code ${exitCode}).`;
  }

  return `apt-get exited with code ${exitCode}.`;
}

/**
 * Replace the package with apt.
 *
 * @param {Object} context
 * @return {Promise<Object>}
 */
async function upgradeDebPackage(context) {
  const { expectedDebVersion, rootAccess } = context;

  // A dpkg database that was already broken produces apt failures that have nothing to do with
  // us, and blaming the upgrade for them sends the operator looking in the wrong place.
  const audit = await runStep(context, UPGRADE_STEP.DPKG_AUDIT, {
    file: DPKG_PATH,
    args: ['--audit'],
    env: context.probeEnv,
    timeout: QUICK_TIMEOUT_MS,
  });

  if (audit.spawnError !== null) {
    throw new PackageUpgradeError({
      step: UPGRADE_STEP.DPKG_AUDIT,
      summary: `Could not run ${DPKG_PATH} --audit: ${audit.spawnError.message}`,
      packageState: PACKAGE_STATE.UNCHANGED,
      elevation: context.elevation,
      commands: context.commands,
    });
  }

  // dpkg reports its findings on stdout and still exits 0 on some versions, so the report
  // itself is the signal rather than the exit code alone.
  const auditReport = sanitizeOutput(audit.stdout, audit.stderr);

  if (audit.exitCode !== 0 || auditReport.length > 0) {
    throw new PackageUpgradeError({
      step: UPGRADE_STEP.DPKG_AUDIT,
      summary: 'dpkg reports packages in a broken state on this host. That is not caused by the upgrade,'
        + ' and upgrading now would fail in a way that looks like it was.',
      packageState: PACKAGE_STATE.UNCHANGED,
      output: auditReport,
      exitCode: audit.exitCode,
      instructions: ['sudo dpkg --configure -a', 'sudo apt-get --fix-broken install'],
      elevation: context.elevation,
      commands: context.commands,
    });
  }

  const before = await queryInstalledDebVersion(context);

  if (before.version === null) {
    throw new PackageUpgradeError({
      step: UPGRADE_STEP.QUERY_INSTALLED_VERSION,
      summary: `dpkg does not report an installed version of ${PACKAGE_NAME}, so there is nothing to upgrade.`,
      packageState: PACKAGE_STATE.UNCHANGED,
      output: sanitizeOutput(before.result.stdout, before.result.stderr),
      exitCode: before.result.exitCode,
      elevation: context.elevation,
      commands: context.commands,
    });
  }

  const command = buildAptInstallCommand(context);
  const invocation = context.authorizeBeforeLaunch && rootAccess.elevation === ROOT_ACCESS.ALREADY_ROOT
    ? { ...command, env: buildAptEnv() } : buildPrivilegedInvocation(rootAccess, command);

  const install = await runInstall(context, UPGRADE_STEP.APT_INSTALL, {
    ...invocation,
    timeout: context.installTimeoutMs,
  });

  if (isLaunchFailure(install.spawnError)) {
    throw new PackageUpgradeError({
      step: UPGRADE_STEP.APT_INSTALL,
      summary: `Could not run ${invocation.file}: ${install.spawnError.message}`,
      packageState: PACKAGE_STATE.UNCHANGED,
      instructions: context.manualInstructions,
      elevation: context.elevation,
      commands: context.commands,
    });
  }

  if (install.exitCode !== 0 || install.spawnError || install.ioError) {
    const output = sanitizeOutput(
      install.stdout,
      install.stderr,
      install.spawnError?.message ?? install.ioError?.message ?? install.signal,
    );

    await failAfterPackageManager(context, {
      step: UPGRADE_STEP.APT_INSTALL,
      summary: describeAptFailure(context, install.exitCode, output),
      output,
      exitCode: install.exitCode,
      instructions: context.manualInstructions,
    });
  }

  // apt exits 0 for "0 upgraded" exactly as it does for a real upgrade, so what dpkg records
  // now is the only evidence that anything happened.
  const after = await queryInstalledDebVersion(context);

  if (after.version === null) {
    await failAfterPackageManager(context, {
      step: UPGRADE_STEP.VERIFY_INSTALLED_VERSION,
      summary: 'apt-get reported success but dpkg no longer reports an installed version of dashmate.',
      output: sanitizeOutput(after.result.stdout, after.result.stderr),
      exitCode: after.result.exitCode,
    });
  }

  if (after.version === expectedDebVersion && after.version === before.version) {
    await failAfterPackageManager(context, {
      step: UPGRADE_STEP.VERIFY_INSTALLED_VERSION,
      summary: `apt-get exited 0 but dashmate is still ${after.version}, the version that was already installed:`
        + ' nothing was upgraded.',
      installedVersion: after.version,
      instructions: ['sudo apt-get update', `apt-cache policy ${PACKAGE_NAME}`, 'apt-mark showhold'],
    });
  }

  if (after.version !== expectedDebVersion) {
    // The version is pinned in the argv, so apt should have refused rather than reach here.
    // Getting here means the package on disk is not the approved one, and unlike every other
    // failure in this function the binary really was replaced.
    throw new PackageUpgradeError({
      step: UPGRADE_STEP.VERIFY_INSTALLED_VERSION,
      summary: `apt-get exited 0 but dashmate is now ${after.version}, not the ${expectedDebVersion} that was approved.`
        + ' The installed package is not the approved one, and the node has not been activated for it.',
      packageState: PACKAGE_STATE.UNAPPROVED,
      installedVersion: after.version,
      instructions: [
        `sudo apt-get install --only-upgrade ${PACKAGE_NAME}=${expectedDebVersion}`,
        `apt-cache policy ${PACKAGE_NAME}`,
      ],
      elevation: context.elevation,
      commands: context.commands,
    });
  }

  return {
    previousVersion: before.version,
    installedVersion: after.version,
    versionScheme: 'debian',
    verifiedBy: 'dpkg-query',
  };
}

/**
 * Find npm without going through PATH.
 *
 * A global install puts npm in the same prefix it puts dashmate, and the node running us lives
 * beside its own npm. Either is the npm that owns this installation; PATH is whatever the
 * caller's shell happened to be, which is the ambiguity an upgrade must not inherit.
 *
 * @param {Object} context
 * @return {Promise<string>}
 */
async function locateNpm(context) {
  const found = await locateNpmExecutable({
    npmGlobalPrefix: context.npmGlobalPrefix,
    nodeExecPath: context.nodeExecPath,
    pathExists: context.pathExists,
  });

  if (found === null) {
    throw new PackageUpgradeError({
      step: UPGRADE_STEP.LOCATE_NPM,
      summary: 'npm could not be found next to this installation, and it is deliberately not looked up on PATH.',
      packageState: PACKAGE_STATE.UNCHANGED,
      instructions: context.manualInstructions,
      elevation: context.elevation,
      commands: context.commands,
    });
  }

  return found;
}

/**
 * Read the version npm has installed globally.
 *
 * The package manifest is read first because it is what npm just wrote, and executing the
 * freshly installed binary is the fallback if the manifest cannot be read.
 *
 * @param {Object} context
 * @return {Promise<{version: string|null, verifiedBy: string|null, reason: string}>}
 */
async function readNpmInstalledVersion(context) {
  const manifestPath = path.join(
    context.npmGlobalPrefix,
    'lib',
    'node_modules',
    PACKAGE_NAME,
    'package.json',
  );

  try {
    const manifest = JSON.parse(await context.readFile(manifestPath));

    if (isValidVersion(manifest?.version)) {
      return { version: manifest.version, verifiedBy: manifestPath, reason: '' };
    }
  } catch (e) {
    context.warnings.push(`Could not read ${manifestPath}: ${e.message}`);
  }

  const health = await verifyDashmateRuns(context);

  if (health.ran && health.version !== null) {
    return { version: health.version, verifiedBy: `${context.binPath} --version`, reason: '' };
  }

  return {
    version: null,
    verifiedBy: null,
    reason: health.ran ? 'dashmate --version printed no version' : health.reason,
  };
}

/**
 * Replace the package with npm.
 *
 * One attempt, never a retry: a global install that failed part way has already removed files,
 * and running it again on a hunch is how a recoverable failure becomes an unrecoverable one.
 *
 * @param {Object} context
 * @return {Promise<Object>}
 */
async function upgradeNpmPackage(context) {
  const { version } = context;

  const npmPath = await locateNpm(context);

  const install = await runInstall(context, UPGRADE_STEP.NPM_INSTALL, {
    file: npmPath,
    args: context.npmInstallArgs,
    env: buildNpmEnv(context.env, context.nodeExecPath),
    timeout: context.installTimeoutMs,
  });

  if (isLaunchFailure(install.spawnError)) {
    throw new PackageUpgradeError({
      step: UPGRADE_STEP.NPM_INSTALL,
      summary: `Could not run ${npmPath}: ${install.spawnError.message}`,
      packageState: PACKAGE_STATE.UNCHANGED,
      instructions: context.manualInstructions,
      elevation: context.elevation,
      commands: context.commands,
    });
  }

  if (install.exitCode !== 0 || install.spawnError || install.ioError) {
    const output = sanitizeOutput(
      install.stdout,
      install.stderr,
      install.spawnError?.message ?? install.ioError?.message ?? install.signal,
    );

    await failAfterPackageManager(context, {
      step: UPGRADE_STEP.NPM_INSTALL,
      summary: `npm exited with code ${install.exitCode}.`
        + ' If npm could not write to its global prefix, check the directory ownership and permissions'
        + ' before retrying; for version managers such as nvm, volta or asdf, fix ownership instead of'
        + ' using sudo.',
      output,
      exitCode: install.exitCode,
      instructions: context.manualInstructions,
    });
  }

  const installed = await readNpmInstalledVersion(context);

  if (installed.version === null) {
    throw new PackageUpgradeError({
      step: UPGRADE_STEP.VERIFY_INSTALLED_VERSION,
      summary: 'npm exited 0, so the upgrade probably did happen, but which version is now installed could not'
        + ` be read back: ${installed.reason}. An unverified upgrade is not one this command will report as done.`,
      packageState: PACKAGE_STATE.UNVERIFIED,
      instructions: dedupe([`${PACKAGE_NAME} --version`, ...context.manualInstructions]),
      elevation: context.elevation,
      commands: context.commands,
    });
  }

  if (installed.version !== version) {
    throw new PackageUpgradeError({
      step: UPGRADE_STEP.VERIFY_INSTALLED_VERSION,
      summary: `npm exited 0 but the installed dashmate is ${installed.version}, not the ${version} that was approved.`,
      packageState: PACKAGE_STATE.UNAPPROVED,
      installedVersion: installed.version,
      instructions: context.manualInstructions,
      elevation: context.elevation,
      commands: context.commands,
    });
  }

  return {
    previousVersion: null,
    installedVersion: installed.version,
    versionScheme: 'semver',
    verifiedBy: installed.verifiedBy,
  };
}

/**
 * Replace the dashmate package with the given version.
 *
 * @param {Object} options
 * @param {string} options.installMethod - one of INSTALL_METHODS, from detectInstallMethod
 * @param {string} options.version - application version to install, re-validated here
 * @param {string} options.expectedDebVersion - required on the deb path: the exact Debian
 *   version apt must install. Debian ordering and application semver are different orderings
 *   over different strings, so only the caller that resolved the candidate from apt knows it.
 *   Pass the exact version selected after refreshing apt package lists.
 * @param {string|null} [options.binPath] - absolute path of the installed dashmate executable,
 *   from detectInstallMethod. Used to prove dashmate still runs after a failure. It is executed,
 *   so it must come from detection and never from the environment: `DASHMATE_BINPATH` is the
 *   tarball wrapper's variable, and the only thing keeping an environment-supplied path out of
 *   here is the install-method gate below refusing tarball installs.
 * @param {string|null} [options.npmGlobalPrefix] - from detectInstallMethod's evidence, which
 *   derives it from the running package root. Never from config or the environment: npm is
 *   executed out of it.
 * @param {string} [options.registryUrl] - the registry URL returned with the npm candidate
 * @param {RootAccess} [options.rootAccess] - from ensureRootAccess. When omitted, root access is
 *   established here without a prompt, so a caller that forgot cannot end up asking for a
 *   password from inside a progress renderer.
 * @param {number} [options.lockTimeoutSeconds]
 * @param {number} [options.installTimeoutMs] - 0 disables, which is the default
 * @param {number|null} [options.euid]
 * @param {string} [options.platform]
 * @param {NodeJS.ProcessEnv} [options.env]
 * @param {string} [options.nodeExecPath]
 * @param {function} [options.runCommand] - injection seam for tests
 * @param {function} [options.runInteractiveCommand] - injection seam for tests
 * @param {function} [options.pathExists] - injection seam for tests
 * @param {function} [options.readFile] - injection seam for tests
 * @return {Promise<PackageUpgradeResult>}
 * @throws {PackageUpgradeError} on every failure. A rejection of any other type is a bug in this
 *   module, and a caller that sees one must treat it as PACKAGE_STATE.UNCERTAIN.
 */
export default async function upgradePackage(options = {}) {
  /**
   * @typedef {Object} PackageUpgradeResult
   * @property {string} method - install method the upgrade went through
   * @property {string} version - application version that was requested
   * @property {string} packageState - always PACKAGE_STATE.UPGRADED
   * @property {string} elevation - one of ROOT_ACCESS
   * @property {string|null} previousVersion - package version before, where the manager records one
   * @property {string} installedVersion - package version read back afterwards
   * @property {string} versionScheme - `debian` or `semver`. On the deb path installedVersion is
   *   a Debian version (`4.2.0~rc.3-1`) and is NOT comparable with what `dashmate --version`
   *   prints; `version` is the application version to compare against that.
   * @property {string} verifiedBy - what the installed version was read from
   * @property {string[]} warnings
   * @property {Array} commands - every invocation made, in order
   */
  const {
    installMethod,
    version,
    expectedDebVersion = null,
    binPath = null,
    npmGlobalPrefix = null,
    registryUrl = DEFAULT_NPM_REGISTRY,
    rootAccess = null,
    lockTimeoutSeconds = DEFAULT_LOCK_TIMEOUT_SECONDS,
    installTimeoutMs = DEFAULT_INSTALL_TIMEOUT_MS,
    authorizeBeforeLaunch,
    euid = readEuid(),
    platform = process.platform,
    env = process.env,
    nodeExecPath = process.execPath,
    runCommand,
    runInteractiveCommand = defaultRunInteractiveCommand,
    pathExists = defaultPathExists,
    readFile = defaultReadFile,
  } = options;

  const invalidInput = (summary) => new PackageUpgradeError({
    step: UPGRADE_STEP.VALIDATE_INPUT,
    summary,
    packageState: PACKAGE_STATE.UNCHANGED,
    elevation: euid === 0 ? ROOT_ACCESS.ALREADY_ROOT : ROOT_ACCESS.NONE,
  });

  // Validated again even though the caller validated it. This is the last point before the
  // value becomes an argv token, and npm parses that token as a package specifier: `git+https`,
  // `file:`, a tarball URL and an `npm:` alias are all things npm would happily install.
  if (!isValidVersion(version)) {
    throw invalidInput(`"${sanitizeOutput(String(version)).slice(0, MAX_VERSION_LENGTH)}" is not a dashmate version.`);
  }

  if (installMethod !== INSTALL_METHOD_DEB && installMethod !== INSTALL_METHOD_NPM) {
    throw invalidInput(`dashmate cannot upgrade a "${sanitizeOutput(String(installMethod)).slice(0, 32)}" installation for you.`
      + ' Only the deb and npm channels can be driven; anything else is replaced by hand.');
  }

  if (installMethod === INSTALL_METHOD_DEB) {
    if (platform !== 'linux') {
      throw invalidInput(`A deb installation cannot be upgraded on ${sanitizeOutput(String(platform)).slice(0, 32)}.`);
    }

    if (!isValidDebVersion(expectedDebVersion)) {
      throw invalidInput('Upgrading a deb installation needs the exact Debian version to install.'
        + ' It cannot be derived from application semver here: the caller resolved the candidate from apt and is'
        + ' the only thing that knows which Debian version was approved.');
    }

    if (debVersionToApplicationVersion(expectedDebVersion) !== version) {
      throw invalidInput(`The Debian version "${expectedDebVersion}" was not built from dashmate ${version}.`);
    }
  }

  if (binPath !== null && !isUsableAbsolutePath(binPath)) {
    throw invalidInput('The dashmate executable path must be a normalized absolute path.');
  }

  if ((installMethod === INSTALL_METHOD_NPM || npmGlobalPrefix !== null)
    && !isUsableAbsolutePath(npmGlobalPrefix)) {
    throw invalidInput('An npm upgrade requires a detected global prefix with a normalized absolute path.');
  }

  if (!isUsableAbsolutePath(nodeExecPath)) {
    throw invalidInput('The node executable path must be a normalized absolute path.');
  }

  if (!Number.isInteger(lockTimeoutSeconds) || lockTimeoutSeconds < 0) {
    throw invalidInput('The dpkg lock timeout must be a whole number of seconds.');
  }

  if (!Number.isInteger(installTimeoutMs) || installTimeoutMs < 0) {
    throw invalidInput('The package manager timeout must be a whole number of milliseconds, or 0 for none.');
  }

  if (rootAccess !== null && !isValidRootAccess(rootAccess)) {
    throw invalidInput('The root access record is not one this module produced.'
      + ' Pass the result of ensureRootAccess unchanged, or omit it.');
  }

  const npmRegistry = installMethod === INSTALL_METHOD_NPM ? normalizeNpmRegistry(registryUrl) : null;

  if (installMethod === INSTALL_METHOD_NPM && npmRegistry === null) {
    throw invalidInput('An npm upgrade requires an HTTPS registry URL without credentials, a query, or a fragment.');
  }

  const npmInstallArgs = [
    'install', '-g', '--prefix', npmGlobalPrefix, '--registry', npmRegistry, `${PACKAGE_NAME}@${version}`,
  ];
  const manualInstructions = installMethod === INSTALL_METHOD_DEB
    ? aptManualInstructions(expectedDebVersion)
    : [`npm ${npmInstallArgs.map(quoteShellArgument).join(' ')}`];

  const context = {
    installMethod,
    version,
    expectedDebVersion,
    binPath,
    npmGlobalPrefix,
    npmInstallArgs,
    lockTimeoutSeconds,
    installTimeoutMs,
    env,
    nodeExecPath,
    runCommand: runCommand ?? defaultRunCommand,
    authorizeBeforeLaunch,
    runTransaction: (file, args, settings, onSpawn) => {
      if (!runCommand) {
        return defaultRunTransaction(file, args, { ...settings, onSpawn });
      }
      const pending = runCommand(file, args, settings);
      onSpawn();
      return pending;
    },
    pathExists,
    readFile,
    probeEnv: buildProbeEnv(env),
    manualInstructions,
    recoveryInstructions: installMethod === INSTALL_METHOD_DEB
      ? ['sudo dpkg --configure -a', `sudo apt-get install --reinstall ${PACKAGE_NAME}`]
      : manualInstructions,
    commands: [],
    warnings: [],
    packageManagerRan: false,
    rootAccess: null,
    elevation: euid === 0 ? ROOT_ACCESS.ALREADY_ROOT : ROOT_ACCESS.NONE,
  };

  try {
    if (installMethod === INSTALL_METHOD_DEB) {
      context.rootAccess = rootAccess ?? await ensureRootAccess({
        euid,
        env,
        interactive: false,
        lockTimeoutSeconds,
        expectedDebVersion,
        runCommand,
        runInteractiveCommand,
        pathExists,
      });

      context.elevation = context.rootAccess.elevation;
      context.warnings = dedupe([...context.warnings, ...context.rootAccess.warnings]);
    }

    const outcome = installMethod === INSTALL_METHOD_DEB
      ? await upgradeDebPackage(context)
      : await upgradeNpmPackage(context);

    return {
      method: installMethod,
      version,
      packageState: PACKAGE_STATE.UPGRADED,
      elevation: context.elevation,
      warnings: context.warnings,
      commands: context.commands,
      ...outcome,
    };
  } catch (e) {
    if (e instanceof PackageUpgradeError) {
      throw e;
    }

    // Nothing may leave this module without a package state. A caller deciding whether to
    // activate a node reads that field, and an undefined one reads as "not uncertain".
    throw new PackageUpgradeError({
      step: UPGRADE_STEP.UNEXPECTED,
      code: e?.code,
      summary: `dashmate could not complete the package upgrade: ${sanitizeOutput(String(e?.message ?? e))}`,
      packageState: context.packageManagerRan
        ? PACKAGE_STATE.UNCERTAIN
        : PACKAGE_STATE.UNCHANGED,
      instructions: context.packageManagerRan
        ? dedupe([...context.recoveryInstructions, ...manualInstructions])
        : manualInstructions,
      elevation: context.elevation,
      commands: context.commands,
    });
  }
}
