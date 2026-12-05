import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { Flags } from '@oclif/core';
import { asValue } from 'awilix';
import lockfile from 'proper-lockfile';

import BaseCommand from '../oclif/command/BaseCommand.js';
import HomeDir from '../config/HomeDir.js';
import Config from '../config/Config.js';
import { getComposeProjectName } from '../config/generateEnvsFactory.js';
import { DASHMATE_VERSION, OUTPUT_FORMATS } from '../constants.js';
import detectInstallMethod, { INSTALL_METHODS } from '../update/detectInstallMethod.js';
import {
  applyUpdates, combineHomePlans, listRunningContainers, planUpdate, updatePackage,
} from '../update/autoUpdatePhases.js';
import { assertSupportedInstall, AUTO_UPDATE_REQUIREMENTS } from '../update/autoUpdateScheduler.js';
import {
  AUTO_UPDATE_STATE, INTERRUPTED_RESTART, recordPackageFailure,
} from '../update/autoUpdateState.js';
import {
  asUser, DEB_DASHMATE, DEB_STATE_DIR, enabledTimerUsers, lookupUser, prepareDebStateDirectory,
  runPlan, spawnPhase, startFailureRecorder, SUPERVISOR_ENV, watchPhaseAbort,
} from '../update/autoUpdateSupervisor.js';
import { isUpdateWithinPolicy } from '../update/autoUpdatePolicy.js';
import { isUsableAbsolutePath } from '../update/npmRegistry.js';
import readAutoUpdateConfigs from '../update/readAutoUpdateConfigs.js';
import { assertRunningReplicas } from '../update/restartUpdatedNode.js';
import rootApplyHome from '../update/rootApplyHome.js';
import upgradePackage, { ensureRootAccess, PACKAGE_STATE, refreshAptLists } from '../update/upgradePackage.js';
import resolveUpdateCandidate from '../update/resolveUpdateCandidate.js';

// Keep three quarters of an hour for stop and start after the last safe stop boundary.
const STOP_BUDGET_MS = 5 * 3600000;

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
    phase: Flags.string({ hidden: true, options: ['plan', 'authorize', 'apply', 'record'], exclusive: ['user'] }),
  };

  cancellation = new AbortController();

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
    const resolved = this.root ? rootApplyHome({ create: false })
      : { home: override ?? path.join(os.homedir(), '.dashmate'), exists: true };
    if (!resolved.exists) {
      this.homeAbsent = true;
      return;
    }
    const { home } = resolved;
    this.environment.DASHMATE_HOME_DIR = home;
    this.homeDir = new HomeDir(home, true);
    this.stateFile = this.homeDir.joinPath(AUTO_UPDATE_STATE);
  }

  async readConfigs() {
    const { configs, projectId } = readAutoUpdateConfigs(this.homeDir);
    if (configs.length === 0) {
      return { configs, listContainers: async () => [] };
    }
    const container = await this.createContainer(this.environment);
    container.register({
      homeDir: asValue(this.homeDir),
      configFile: asValue({ getProjectId: () => projectId }),
    });
    const docker = container.resolve('docker');
    return {
      configs,
      docker,
      listContainers: (config, signal) => (
        listRunningContainers(docker, getComposeProjectName(projectId, config.getName()), signal)
      ),
      verifyRecovered: async (snapshot, running, signal, expectedReplicas) => {
        const complete = expectedReplicas?.core > 0 && expectedReplicas?.dashmate_helper > 0
          && Object.values(expectedReplicas).every((count) => Number.isSafeInteger(count) && count >= 0);
        const config = new Config(snapshot.getName(), snapshot.options, true);
        const replicas = complete ? expectedReplicas
          : await container.resolve('dockerCompose').getServiceReplicas(config, { signal });
        const services = running.map(({ Labels }) => ({ Service: Labels?.['com.docker.compose.service'] }));
        assertRunningReplicas(services, replicas);
        return true;
      },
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

  async homePlan({ locked = false, hostWide = false, home = this.homeDir } = {}) {
    if (!home) {
      return { mode: 'off', veto: false, unknown: false, projects: [], foreign: [] };
    }
    const inspect = async () => {
      const { configs, projectId } = readAutoUpdateConfigs(home);
      const container = await this.createContainer(this.environment);
      const docker = container.resolve('docker');
      const project = (config) => getComposeProjectName(projectId, config.getName());
      const signal = AbortSignal.any([this.cancellation.signal, AbortSignal.timeout(60000)]);
      const plan = await planUpdate(
        configs,
        (config) => listRunningContainers(docker, project(config), signal),
        { checkOptOutsWhenOff: hostWide },
      );
      const projects = configs.map(project);
      const result = {
        mode: plan.mode,
        veto: plan.veto === true,
        unknown: false,
        projectPrefix: getComposeProjectName(projectId, ''),
        projects,
        foreign: [],
      };
      if (hostWide) {
        try {
          const running = await listRunningContainers(docker, undefined, signal);
          result.foreign = [...new Set(running.map(({ Labels }) => Labels?.['com.docker.compose.project'])
            .filter((name) => /^dashmate_[A-Za-z0-9_.-]{1,90}$/.test(name)
              && !projects.includes(name)))];
        } catch {
          result.unknown = true;
        }
      }
      return result;
    };
    if (!locked || !fs.existsSync(home.getPath())) {
      return inspect();
    }
    const container = await this.createContainer(this.environment);
    container.register({ homeDir: asValue(home) });
    const repository = container.resolve('configFileRepository');
    repository.acquire({ wait: false });
    try {
      const plan = await inspect();
      if (!repository.isExclusive()) {
        throw new Error('Lost the config lock while authorizing an automatic update.');
      }
      return plan;
    } finally {
      repository.release();
    }
  }

  async sharedPlan(locked = false) {
    const args = ['auto-update', '--phase', locked ? 'authorize' : 'plan'];
    const options = { locked, hostWide: this.deb === true };
    const owner = this.account ? await runPlan(this.invocation(args)) : await this.homePlan(options);
    if (!this.deb || owner.mode === 'off' || owner.veto) {
      return combineHomePlans([owner]);
    }

    const peers = await Promise.all([...enabledTimerUsers()]
      .filter((name) => name !== (this.account?.name ?? 'root'))
      .map(async (name) => {
        try {
          if (name === 'root') {
            const { home, exists } = rootApplyHome({ create: false, override: path.join(os.userInfo().homedir, '.dashmate') });
            return this.homePlan({ ...options, home: exists ? new HomeDir(home, true) : null });
          }
          const account = await lookupUser(name);
          return await runPlan(asUser(account, args, {}));
        } catch {
          return { mode: 'off', veto: false, unknown: true, projects: [], foreign: [] };
        }
      }));
    return combineHomePlans([owner, ...peers], this.environment.DASHMATE_AUTO_UPDATE_ALLOW_SHARED_PACKAGE === '1');
  }

  invocation(args, environment = this.environment) {
    if (this.account) {
      return asUser(this.account, args, environment);
    }
    return this.deb
      ? { file: DEB_DASHMATE, args }
      : { file: process.execPath, args: [this.install.binPath, ...args] };
  }

  async runApply(name, deadline) {
    const invocation = this.invocation([
      'update', '--apply', `--config=${name}`, '--non-interactive', '--format', 'json', '--auto-update',
    ]);
    const env = {
      ...this.environment,
      DASHMATE_AUTO_UPDATE_DEADLINE: String(deadline),
      DASHMATE_AUTO_UPDATE_CONTROL_PIPE: '1',
    };
    const { code, stdout } = await spawnPhase(invocation, { env, capture: true, signal: this.cancellation.signal });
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

  async apply({
    packageResult = JSON.parse(this.environment.DASHMATE_AUTO_UPDATE_PACKAGE ?? '{"outcome":"off"}'),
    deadline = Number(this.environment.DASHMATE_AUTO_UPDATE_DEADLINE ?? (Date.now() + STOP_BUDGET_MS)),
  } = {}) {
    if (!Number.isSafeInteger(deadline) || deadline <= 0) {
      throw new Error('Invalid automatic update deadline.');
    }
    const {
      configs, listContainers, docker, verifyRecovered,
    } = await this.readConfigs();
    const status = await applyUpdates(configs, {
      packageResult,
      listContainers,
      docker,
      verifyRecovered: this.dryRun ? undefined : verifyRecovered,
      runApply: (name, stopDeadline) => this.runApply(name, stopDeadline),
      stateFile: this.stateFile,
      dryRun: this.dryRun || !fs.existsSync(this.homeDir.getPath()),
      deadline,
      signal: this.cancellation.signal,
    });
    this.report(status);
  }

  report(status) {
    if (this.parsedFlags.format === OUTPUT_FORMATS.JSON) {
      this.log(JSON.stringify(status));
    } else {
      this.log(status.mode === 'off' && status.outcome === 'off'
        ? 'auto-update is off'
        : `Auto-update ${status.mode} · ${status.outcome}`);
      if (status.package.message) {
        this.log(status.package.message);
      }
      for (const [name, { outcome, message }] of Object.entries(status.configs)) {
        this.log(`${name} · ${outcome}${message ? ` · ${message}` : ''}`);
      }
    }
    process.exitCode = ['failed', INTERRUPTED_RESTART, 'unknown'].includes(status.outcome) ? 1 : 0;
  }

  async packagePhase(mode, deadline) {
    return updatePackage({
      updater: {
        ensureRootAccess, refreshAptLists, resolveUpdateCandidate, upgradePackage,
      },
      installMethod: this.install,
      mode,
      seenFile: this.deb ? path.join(DEB_STATE_DIR, 'auto-update-seen.json') : this.stateFile,
      dryRun: this.dryRun,
      assertLock: () => this.assertLock(),
      deadline,
      authorize: async (candidate) => {
        const { mode: authorizedMode } = await this.sharedPlan(true);
        return isUpdateWithinPolicy(
          DASHMATE_VERSION,
          candidate.installableVersion,
          authorizedMode,
          candidate.reason === 'package-rebuild-available',
        );
      },
    });
  }

  assertLock() {
    this.cancellation.signal.throwIfAborted();
  }

  async recordFailure() {
    this.log('ready');
    process.stdin.setEncoding('utf8');
    let input = '';
    for await (const chunk of process.stdin) {
      input += chunk;
      if (input.length > 65536) {
        throw new Error('Automatic update package status is too large.');
      }
    }
    if (input && !this.dryRun && !this.homeAbsent && fs.existsSync(this.homeDir.getPath())) {
      const { mode, packageResult } = JSON.parse(input);
      recordPackageFailure(this.stateFile, mode, packageResult);
    }
  }

  async tick() {
    const deadline = Date.now() + STOP_BUDGET_MS;
    const plan = this.deb ? await this.sharedPlan() : { mode: await this.plan() };
    const { mode } = plan;
    this.assertLock();
    const finishRecord = this.account && mode !== 'off' && !this.dryRun
      ? await startFailureRecorder(this.invocation(['auto-update', '--phase', 'record']), { env: SUPERVISOR_ENV })
      : null;
    let packageResult;
    let failed = false;
    try {
      this.assertLock();
      packageResult = mode === 'off' ? { outcome: 'off', message: plan.message }
        : await this.packagePhase(mode, deadline);
      this.assertLock();
      failed = packageResult.outcome === 'failed'
        || (packageResult.outcome === 'unknown' && packageResult.packageState !== PACKAGE_STATE.UNCHANGED);
      if (failed) {
        this.report({
          mode, outcome: 'failed', package: packageResult, configs: {},
        });
      }
    } finally {
      if (finishRecord) {
        await finishRecord(failed ? { mode, packageResult } : null);
      }
    }
    this.assertLock();
    if (failed) {
      if (!this.account && !this.dryRun) {
        recordPackageFailure(this.stateFile, mode, packageResult);
      }
      return;
    }
    if (!this.deb && packageResult.outcome !== 'upgraded') {
      await this.apply({ packageResult, deadline });
      return;
    }

    const environment = {
      ...this.environment,
      DASHMATE_AUTO_UPDATE_PACKAGE: JSON.stringify(packageResult),
      DASHMATE_AUTO_UPDATE_DEADLINE: String(deadline),
    };
    const invocation = this.invocation([
      'auto-update', '--phase', 'apply', '--format', this.parsedFlags.format,
      ...(this.dryRun ? ['--dry-run'] : []),
    ], environment);
    const { code } = await spawnPhase(invocation, {
      env: this.account ? SUPERVISOR_ENV : environment,
      signal: this.cancellation.signal,
    });
    this.assertLock();
    process.exitCode = code;
  }

  async run() {
    const { phase } = this.parsedFlags;
    if (phase === 'plan' || phase === 'authorize') {
      this.log(JSON.stringify(await this.homePlan({ locked: phase === 'authorize', hostWide: true })));
      return;
    }
    if (phase === 'record') {
      await this.recordFailure();
      return;
    }
    if (this.homeAbsent || (!this.deb && !fs.existsSync(this.homeDir.getPath()))) {
      this.report({
        mode: 'off', outcome: 'off', package: { outcome: 'off' }, configs: {},
      });
      return;
    }
    if (phase === 'apply' || this.dryRun) {
      const cleanup = watchPhaseAbort(this.cancellation, { pipe: phase === 'apply' });
      try {
        if (phase === 'apply') {
          await this.apply();
        } else {
          await this.tick();
        }
      } finally {
        cleanup();
      }
      return;
    }

    if (this.deb) {
      prepareDebStateDirectory();
    }
    const lockPath = this.deb ? path.join(DEB_STATE_DIR, 'auto-update.lock')
      : this.homeDir.joinPath('.auto-update.lock');
    let release;
    try {
      release = await lockfile.lock(lockPath, {
        lockfilePath: lockPath,
        realpath: false,
        retries: 0,
        stale: 60000,
        onCompromised: () => {
          this.lockLost = true;
          this.cancellation.abort(new Error('Lost the automatic update lock.'));
        },
      });
    } catch (error) {
      if (error.code === 'ELOCKED') {
        throw new Error('Another Dashmate automatic update is running.');
      }
      throw error;
    }
    const cleanup = watchPhaseAbort(this.cancellation);
    try {
      await this.tick();
    } finally {
      cleanup();
      if (!this.lockLost) {
        await release();
      }
    }
  }
}
