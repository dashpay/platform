import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { Flags } from '@oclif/core';
import { asValue } from 'awilix';
import lockfile from 'proper-lockfile';

import BaseCommand from '../oclif/command/BaseCommand.js';
import HomeDir from '../config/HomeDir.js';
import ConfigFileNotFoundError from '../config/errors/ConfigFileNotFoundError.js';
import { OUTPUT_FORMATS } from '../constants.js';
import detectInstallMethod, { INSTALL_METHODS } from '../update/detectInstallMethod.js';
import {
  applyUpdates, listRunningContainers, planUpdate, updatePackage,
} from '../update/autoUpdatePhases.js';
import { assertSupportedInstall, AUTO_UPDATE_REQUIREMENTS } from '../update/autoUpdateScheduler.js';
import { AUTO_UPDATE_STATE, INTERRUPTED_RESTART } from '../update/autoUpdateState.js';
import {
  asUser, DEB_DASHMATE, lookupUser, runPlan, spawnPhase, SUPERVISOR_ENV,
} from '../update/autoUpdateSupervisor.js';
import { isUsableAbsolutePath } from '../update/npmRegistry.js';
import rootApplyHome from '../update/rootApplyHome.js';
import upgradePackage, { ensureRootAccess, refreshAptLists } from '../update/upgradePackage.js';
import resolveUpdateCandidate from '../update/resolveUpdateCandidate.js';

const DEB_STATE_DIR = '/var/lib/dashmate';

function prepareDebStateDirectory() {
  try {
    fs.mkdirSync(DEB_STATE_DIR, { mode: 0o700 });
  } catch (error) {
    if (error.code !== 'EEXIST') {
      throw error;
    }
  }

  const stats = fs.lstatSync(DEB_STATE_DIR);
  // eslint-disable-next-line no-bitwise
  if (!stats.isDirectory() || stats.uid !== 0 || (stats.mode & 0o022)) {
    throw new Error(`Automatic updates need a root-owned directory at ${DEB_STATE_DIR}.`);
  }
}

export default class AutoUpdateCommand extends BaseCommand {
  static description = 'Check for and apply enrolled automatic updates';

  static flags = {
    user: Flags.string({ description: 'Linux .deb home owner, when run as root' }),
    'dry-run': Flags.boolean({ description: 'preview package and node updates without changing state' }),
    format: Flags.string({
      description: 'display output format',
      options: Object.values(OUTPUT_FORMATS),
      default: OUTPUT_FORMATS.PLAIN,
    }),
    phase: Flags.string({ hidden: true, options: ['plan', 'apply'], exclusive: ['user'] }),
  };

  async detectInstall() {
    return detectInstallMethod();
  }

  async init() {
    const { flags } = await this.parse(this.constructor);
    this.parsedFlags = flags;
    this.dryRun = flags['dry-run'];
    this.environment = { ...process.env };
    this.root = (process.geteuid?.() ?? process.getuid?.()) === 0;

    if (flags.user !== undefined && !this.root) {
      throw new Error('--user requires root on a Linux .deb installation.');
    }
    if (process.platform !== 'linux') {
      throw new Error(AUTO_UPDATE_REQUIREMENTS);
    }

    this.install = await this.detectInstall();
    this.deb = this.install.method === INSTALL_METHODS.DEB;
    assertSupportedInstall(this.install, this.root ? 0 : process.geteuid?.());

    const override = this.environment.DASHMATE_HOME_DIR;
    if (override !== undefined && !isUsableAbsolutePath(override)) {
      throw new Error('DASHMATE_HOME_DIR must be a normalized absolute path for auto-update.');
    }

    if (flags.user !== undefined && flags.user !== 'root') {
      if (!this.deb) {
        throw new Error('--user requires a Linux .deb installation.');
      }
      this.account = await lookupUser(flags.user);
      return;
    }

    if (this.deb && !this.root && flags.phase === undefined) {
      throw new Error('Activate the systemd timer or run auto-update as root with --user for this home.');
    }

    // The regular initializer loads dotenv and can migrate the home. The
    // supervisor must never initialize a delegated home, and the owner only
    // reads config until the new binary runs update --apply.
    const home = this.root ? rootApplyHome({ create: false })
      : override ?? path.join(os.homedir(), '.dashmate');
    this.environment.DASHMATE_HOME_DIR = home;
    this.homeDir = new HomeDir(home, true);
    this.stateFile = this.homeDir.joinPath(AUTO_UPDATE_STATE);
  }

  async readConfigs() {
    const container = await this.createContainer(this.environment);
    container.register({ homeDir: asValue(this.homeDir) });

    let configFile;
    try {
      configFile = container.resolve('configFileRepository').read();
    } catch (error) {
      if (error instanceof ConfigFileNotFoundError) {
        return { configs: [], listContainers: async () => [] };
      }
      throw error;
    }

    container.register({ configFile: asValue(configFile) });
    const docker = container.resolve('docker');
    const generateEnvs = container.resolve('generateEnvs');
    return {
      configs: configFile.getAllConfigs(),
      docker,
      listContainers: (config) => listRunningContainers(config, docker, generateEnvs),
    };
  }

  async plan() {
    const { configs, listContainers } = await this.readConfigs();
    const plan = await planUpdate(configs, listContainers);
    if (plan.message) {
      process.stderr.write(`${plan.message}\n`);
    }
    return plan.packageMode;
  }

  invocation(args, environment = this.environment) {
    if (this.account) {
      return asUser(this.account, args, environment);
    }
    return this.deb
      ? { file: DEB_DASHMATE, args }
      : { file: process.execPath, args: [this.install.binPath, ...args] };
  }

  async runApply(name) {
    const invocation = this.invocation([
      'update', '--apply', `--config=${name}`, '--non-interactive', '--format', 'json', '--auto-update',
    ]);
    const { code, stdout } = await spawnPhase(invocation, { env: this.environment, capture: true });
    let report;
    try {
      report = JSON.parse(stdout);
    } catch {
      return { outcome: 'failed', message: 'Could not read the result of dashmate update --apply.' };
    }
    const { state, message } = report?.node ?? {};
    return {
      outcome: (code === 0 || state === 'deferred') && state ? state : 'failed',
      ...(code !== 0 && state === 'restarted' ? { restarted: true } : {}),
      message: message ?? null,
    };
  }

  async apply() {
    const packageResult = JSON.parse(this.environment.DASHMATE_AUTO_UPDATE_PACKAGE ?? '{"outcome":"off"}');
    const { configs, listContainers, docker } = await this.readConfigs();
    const status = await applyUpdates(configs, {
      packageResult,
      listContainers,
      docker,
      runApply: (name) => this.runApply(name),
      stateFile: this.stateFile,
      dryRun: this.dryRun || !fs.existsSync(this.homeDir.getPath()),
    });

    if (this.parsedFlags.format === OUTPUT_FORMATS.JSON) {
      this.log(JSON.stringify(status));
    } else {
      this.log(status.mode === 'off' && status.outcome === 'off'
        ? 'auto-update is off'
        : `Auto-update ${status.mode} · ${status.outcome}`);
      if (packageResult.message) {
        this.log(packageResult.message);
      }
      for (const [name, { outcome, message }] of Object.entries(status.configs)) {
        this.log(`${name} · ${outcome}${message ? ` · ${message}` : ''}`);
      }
    }
    if (packageResult.outcome === 'unknown' || ['failed', INTERRUPTED_RESTART].includes(status.outcome)
      || Object.values(status.configs).some(({ outcome }) => outcome === 'unknown')) {
      process.exitCode = 1;
    }
  }

  async tick() {
    const mode = this.account
      ? await runPlan(this.invocation(['auto-update', '--phase', 'plan']))
      : await this.plan();
    const seenFile = this.deb ? path.join(DEB_STATE_DIR, 'auto-update-seen.json') : this.stateFile;
    const packageResult = mode === 'off' ? { outcome: 'off' } : await updatePackage({
      updater: {
        ensureRootAccess, refreshAptLists, resolveUpdateCandidate, upgradePackage,
      },
      installMethod: this.install,
      mode,
      seenFile,
      dryRun: this.dryRun,
    });
    const environment = {
      ...this.environment,
      DASHMATE_AUTO_UPDATE_PACKAGE: JSON.stringify(packageResult),
    };
    const invocation = this.invocation([
      'auto-update', '--phase', 'apply', '--format', this.parsedFlags.format,
      ...(this.dryRun ? ['--dry-run'] : []),
    ], environment);
    const { code } = await spawnPhase(invocation, { env: this.account ? SUPERVISOR_ENV : environment });
    process.exitCode = code;
  }

  async run() {
    const { phase } = this.parsedFlags;
    if (phase === 'plan') {
      this.log(await this.plan());
      return;
    }
    if (phase === 'apply') {
      await this.apply();
      return;
    }
    if (!this.deb && !fs.existsSync(this.homeDir.getPath())) {
      await this.apply();
      return;
    }
    if (this.dryRun) {
      await this.tick();
      return;
    }

    if (this.deb) {
      prepareDebStateDirectory();
    }
    const lockPath = this.deb ? path.join(DEB_STATE_DIR, 'auto-update.lock')
      : this.homeDir.joinPath('.auto-update.lock');
    const release = await lockfile.lock(lockPath, {
      lockfilePath: lockPath, realpath: false, retries: 0, stale: 60000,
    });
    try {
      await this.tick();
    } finally {
      await release();
    }
  }
}
