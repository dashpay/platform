import childProcess from 'child_process';
import { promises as fsPromises, constants as fsConstants } from 'fs';
import path from 'path';
import { promisify } from 'util';
import semver from 'semver';

import AbstractError from '../errors/AbstractError.js';
import quoteShellArgument from '../util/quoteShellArgument.js';
import { UNPRINTABLE } from '../util/sanitizeRemoteText.js';
import {
  buildNpmEnv,
  DEFAULT_NPM_REGISTRY,
  isUsableAbsolutePath,
  locateNpmExecutable,
  normalizeNpmRegistry,
} from './npmRegistry.js';
import { INSTALL_METHOD_NPM } from './detectInstallMethod.js';

const execFileAsync = promisify(childProcess.execFile);

const PACKAGE_NAME = 'dashmate';

function isLaunchFailure(error) {
  return error?.code === 'ENOENT' || error?.code === 'EACCES';
}

const QUICK_TIMEOUT_MS = 30000;
const VERSION_CHECK_TIMEOUT_MS = 60000;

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
export function sanitizeOutput(...chunks) {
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
 * Drain transaction output while retaining only the end of each stream.
 *
 * @param {string} file
 * @param {string[]} args
 * @param {Object} options
 * @return {Promise<CommandResult>}
 */
export function defaultRunTransaction(file, args, { env, timeout, onSpawn, cwd }) {
  return new Promise((resolve) => {
    const child = childProcess.spawn(file, args, {
      env,
      timeout,
      cwd,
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
    env: buildNpmEnv(context.env, context.nodeExecPath),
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

export default async function upgradePackage(options = {}) {
  const {
    installMethod,
    version,
    binPath = null,
    npmGlobalPrefix = null,
    registryUrl = DEFAULT_NPM_REGISTRY,
    installTimeoutMs = DEFAULT_INSTALL_TIMEOUT_MS,
    authorizeBeforeLaunch,
    euid = readEuid(),
    env = process.env,
    nodeExecPath = process.execPath,
    runCommand,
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

  if (installMethod !== INSTALL_METHOD_NPM) {
    throw invalidInput(`dashmate cannot upgrade a "${sanitizeOutput(String(installMethod)).slice(0, 32)}" installation for you.`
      + ' Use the verified Debian installer or replace this installation by hand.');
  }

  if (binPath !== null && !isUsableAbsolutePath(binPath)) {
    throw invalidInput('The dashmate executable path must be a normalized absolute path.');
  }

  if (!isUsableAbsolutePath(npmGlobalPrefix)) {
    throw invalidInput('An npm upgrade requires a detected global prefix with a normalized absolute path.');
  }

  if (!isUsableAbsolutePath(nodeExecPath)) {
    throw invalidInput('The node executable path must be a normalized absolute path.');
  }

  if (!Number.isInteger(installTimeoutMs) || installTimeoutMs < 0) {
    throw invalidInput('The package manager timeout must be a whole number of milliseconds, or 0 for none.');
  }

  const npmRegistry = normalizeNpmRegistry(registryUrl);

  if (npmRegistry === null) {
    throw invalidInput('An npm upgrade requires an HTTPS registry URL without credentials, a query, or a fragment.');
  }

  const npmInstallArgs = [
    'install', '-g', '--prefix', npmGlobalPrefix, '--registry', npmRegistry, `${PACKAGE_NAME}@${version}`,
  ];
  const manualInstructions = [`npm ${npmInstallArgs.map(quoteShellArgument).join(' ')}`];

  const context = {
    installMethod,
    version,
    binPath,
    npmGlobalPrefix,
    npmInstallArgs,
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
    manualInstructions,
    recoveryInstructions: manualInstructions,
    commands: [],
    warnings: [],
    packageManagerRan: false,
    elevation: euid === 0 ? ROOT_ACCESS.ALREADY_ROOT : ROOT_ACCESS.NONE,
  };

  try {
    const outcome = await upgradeNpmPackage(context);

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
