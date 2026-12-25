import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { Flags } from '@oclif/core';
import { asValue } from 'awilix';
import lockfile from 'proper-lockfile';
import { runningImageId, recordedImageId } from '../update/pinnedImage.js';
import { debVersionToApplicationVersion } from '../update/debVersion.js';

import BaseCommand from '../oclif/command/BaseCommand.js';
import HomeDir from '../config/HomeDir.js';
import Config from '../config/Config.js';
import { getComposeProjectName } from '../config/generateEnvsFactory.js';
import { DASHMATE_VERSION, OUTPUT_FORMATS } from '../constants.js';
import detectInstallMethod, { INSTALL_METHODS } from '../update/detectInstallMethod.js';
import {
  applyUpdates, combineHomePlans, joinObservations, listRunningContainers, planUpdate,
} from '../update/autoUpdatePhases.js';
import { assertSupportedInstall, AUTO_UPDATE_REQUIREMENTS } from '../update/autoUpdateScheduler.js';
import {
  AUTO_UPDATE_STATE, INTERRUPTED_RESTART, readState, recordDeferredTick, recordPackageFailure,
} from '../update/autoUpdateState.js';
import {
  asUser, assertHomeStillAbsent, DEB_DASHMATE, DEB_STATE_DIR, enabledTimerUsers, lookupUser, prepareDebStateDirectory,
  readHomePlan, readTimerHomeOverride, runPlan, spawnPhase, startStatusRecorder, startLeaseHolder,
  SUPERVISOR_ENV, watchPhaseAbort,
} from '../update/autoUpdateSupervisor.js';
import createPackagePolicy, { openLockIn } from '../update/packagePolicy.js';
import { loadImageLock } from '../update/images/lock.js';
import { isUsableAbsolutePath } from '../update/npmRegistry.js';
import readAutoUpdateConfigs from '../update/readAutoUpdateConfigs.js';
import { assertRunningReplicas } from '../update/restartUpdatedNode.js';
import rootApplyHome from '../update/rootApplyHome.js';
import { PACKAGE_STATE } from '../update/upgradePackage.js';
import installVerifiedPackage, { configuredPackage, packageFailure, preflight, previewPackage } from '../update/installVerifiedPackage.js';
import resolveUpdateCandidate from '../update/resolveUpdateCandidate.js';
import { AUTO_UPDATE_DEADLINE_EXCEEDED, preStopBudget } from '../update/autoUpdateDeadline.js';
import withAbort from '../util/withAbort.js';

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

  async installedVersion() {
    return debVersionToApplicationVersion((await configuredPackage()).version);
  }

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

  async readConfigs(contextSignal) {
    const { configs, projectId } = readAutoUpdateConfigs(this.homeDir);
    if (configs.length === 0) {
      return { configs, listContainers: async () => [] };
    }
    const container = await this.createContainer(this.environment, { signal: contextSignal });
    container.register({
      homeDir: asValue(this.homeDir),
      configFile: asValue({ getProjectId: () => projectId }),
    });
    const docker = container.resolve('docker');
    return {
      configs,
      project: (config) => getComposeProjectName(projectId, config.getName()),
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
        const { pins } = container.resolve('dockerCompose').imageState(config);
        for (const instance of running) {
          const name = instance.Labels?.['com.docker.compose.service'];
          if (!replicas[name]) { continue; }
          const target = recordedImageId(pins[name]);
          if (!target) { return false; }
          if (runningImageId(instance, target) !== target) {
            const containerInfo = docker.getContainer(instance.Id);
            const info = await withAbort(signal, () => containerInfo.inspect({ abortSignal: signal }));
            if (runningImageId(info, target) !== target) { return false; }
          }
        }
        return true;
      },
    };
  }

  async plan(signal) {
    const { configs, listContainers } = await this.readConfigs(signal);
    const plan = await planUpdate(configs, (config) => listContainers(config, signal), { signal });
    if (plan.message) {
      process.stderr.write(`${plan.message}\n`);
    }
    return plan.packageMode;
  }

  async homePlan({ home = this.homeDir, hostWide = false, signal, container, deadline } = {}) {
    const { configs, projectId } = home ? readAutoUpdateConfigs(home) : { configs: [] };
    const services = container ?? await this.createContainer(this.environment, { signal });
    const docker = services.resolve('docker');
    const project = (config) => getComposeProjectName(projectId, config.getName());
    const plan = await planUpdate(
      configs,
      (config) => listRunningContainers(docker, project(config), signal),
      {
        docker,
        project,
        signal,
        deadline,
        inspectOnly: Boolean(container),
        saved: home && !container ? readState(home.joinPath(AUTO_UPDATE_STATE)).lockIn : undefined,
      },
    );
    const projects = configs.map(project);
    const result = {
      mode: plan.mode,
      rows: plan.rows,
      blocker: plan.blocker,
      veto: plan.veto === true,
      unknown: false,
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
        signal?.throwIfAborted();
        result.unknown = true;
      }
    }
    return readHomePlan(JSON.stringify(result));
  }

  async holdHomePlan({
    home = this.homeDir, absentHomePath, hostWide, signal,
  }) {
    signal?.throwIfAborted();
    const homePath = home?.getPath() ?? absentHomePath;
    if (!home || !fs.statSync(homePath, { throwIfNoEntry: false })) {
      // An absent home covers no projects. Docker still has to account for any running ones.
      const plan = await this.homePlan({ home: null, hostWide, signal });
      return {
        plan: { ...plan, homeAbsent: true },
        release() {},
        assertHeld: () => {
          signal?.throwIfAborted();
          assertHomeStillAbsent(homePath);
        },
      };
    }
    const container = await this.createContainer(this.environment, { signal });
    signal?.throwIfAborted();
    container.register({ homeDir: asValue(home) });
    // An existing home can have a config writer even before config.json exists.
    const repository = container.resolve('configFileRepository');
    repository.acquire({ wait: false });
    const release = () => repository.release();
    const assertHeld = () => {
      signal?.throwIfAborted();
      if (!repository.isExclusive()) {
        throw new Error('Lost the config lock while authorizing an automatic update.');
      }
    };
    try {
      const plan = await this.homePlan({
        home, hostWide, signal, container,
      });
      assertHeld();
      return { plan, release, assertHeld };
    } catch (error) {
      release();
      throw error;
    }
  }

  async sharedPlan({ deadline, signal, leases, execute } = {}) {
    const args = ['auto-update', '--phase', leases ? 'authorize' : 'plan'];
    const homeDeadline = () => (leases ? deadline : Math.min(deadline, Date.now() + 150000));
    const environment = { DASHMATE_AUTO_UPDATE_DEADLINE: String(homeDeadline()) };
    const options = { hostWide: this.deb === true, signal };
    const readPlan = async (invocation, homeOptions, homePath) => {
      if (!leases) {
        if (invocation) { return runPlan(invocation, { signal }); }
        const limit = homeDeadline();
        const budget = preStopBudget(limit, signal);
        try {
          const local = { ...homeOptions, signal: budget.signal, deadline: limit };
          return await withAbort(budget.signal, () => this.homePlan(local));
        } finally {
          budget.dispose();
        }
      }
      const lease = await (invocation
        ? startLeaseHolder(invocation, { signal, homePath }) : this.holdHomePlan(homeOptions));
      leases.push(lease);
      return lease.plan;
    };

    const ownerInvocation = this.account && this.invocation(args, { ...this.environment, ...environment });
    const ownerHome = this.account && (this.environment.DASHMATE_HOME_DIR ?? path.join(this.account.home, '.dashmate'));
    const owner = await readPlan(ownerInvocation, options, ownerHome);
    if (!this.deb || owner.mode === 'off' || owner.veto) {
      return combineHomePlans([owner]);
    }

    // Each home holds its own config lease under its owner's UID.
    const peers = [];
    let allowSharedPackage = this.environment.DASHMATE_AUTO_UPDATE_ALLOW_SHARED_PACKAGE === '1';
    for (const name of enabledTimerUsers()) {
      if (name === (this.account?.name ?? 'root')) {
        continue;
      }
      let environmentRead = false;
      try {
        const override = await readTimerHomeOverride(name, { execute, signal });
        environmentRead = true;
        if (name === 'root') {
          const { home, exists } = rootApplyHome({
            create: false, override: override ?? path.join(os.userInfo().homedir, '.dashmate'),
          });
          peers.push(await readPlan(null, exists
            ? { ...options, home: new HomeDir(home, true) }
            : { ...options, home: null, absentHomePath: home }));
        } else {
          const account = await withAbort(signal, () => lookupUser(name, execute));
          environment.DASHMATE_AUTO_UPDATE_DEADLINE = String(homeDeadline());
          const peerEnv = override === undefined ? environment : { ...environment, DASHMATE_HOME_DIR: override };
          const peerHome = override ?? path.join(account.home, '.dashmate');
          peers.push(await readPlan(asUser(account, args, peerEnv), options, peerHome));
        }
      } catch (error) {
        signal?.throwIfAborted();
        if (leases || error.code === AUTO_UPDATE_DEADLINE_EXCEEDED) {
          throw error;
        }
        // A timer whose environment is unknown cannot authorize a shared replacement.
        allowSharedPackage &&= environmentRead;
        peers.push({
          mode: 'off', veto: false, unknown: true, projects: [], foreign: [],
        });
      }
    }
    return combineHomePlans([owner, ...peers], allowSharedPackage);
  }

  async authorizePackage(candidate, deadline) {
    if (!candidate.metadata) { return null; }
    if (this.deb && !enabledTimerUsers().has(this.account?.name ?? 'root')) {
      return null;
    }
    const planDeadline = Math.min(deadline, Date.now() + 60000);
    const budget = preStopBudget(planDeadline, this.cancellation.signal);
    const leases = [];
    const release = async () => {
      budget.dispose();
      await Promise.all(leases.map(async (lease) => lease.release()));
    };
    try {
      const { mode, rows } = await this.sharedPlan({ deadline: planDeadline, signal: budget.signal, leases });
      const policy = this.packagePolicy(joinObservations(rows, this.planRows ?? []));
      const { metadata } = candidate;
      if (mode !== 'off' && policy?.permits(metadata, candidate.reason === 'package-rebuild-available')) {
        return {
          mode,
          release,
          assertHeld: () => {
            budget.signal.throwIfAborted();
            leases.forEach((lease) => lease.assertHeld());
          },
        };
      }
    } catch (error) {
      await release();
      throw error;
    }
    await release();
    return null;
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
    const budget = preStopBudget(deadline, this.cancellation.signal);
    let services;
    try {
      services = await this.readConfigs(budget.signal);
    } catch (error) {
      if (error.code !== AUTO_UPDATE_DEADLINE_EXCEEDED) {
        throw error;
      }
      await this.deferTick({
        message: error.message,
        packageResult: packageResult.outcome === 'off' ? undefined : packageResult,
      });
      return;
    } finally {
      budget.dispose();
    }
    const {
      configs, listContainers, docker, verifyRecovered, project,
    } = services;
    const status = await applyUpdates(configs, {
      packageResult,
      observations: JSON.parse(this.environment.DASHMATE_AUTO_UPDATE_LOCK_IN ?? '{}'),
      project,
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
      if (status.message) {
        this.log(status.message);
        if (status.package.outcome !== status.outcome) {
          this.log(`Package · ${status.package.outcome.replaceAll('-', ' ')}`);
        }
      }
      if (status.package.message) {
        this.log(status.package.message);
      }
      for (const [name, { outcome, message }] of Object.entries(status.configs)) {
        this.log(`${name} · ${outcome}${message ? ` · ${message}` : ''}`);
      }
    }
    process.exitCode = ['failed', INTERRUPTED_RESTART, 'unknown', 'drive-outdated'].includes(status.outcome) ? 1 : 0;
  }

  packagePolicy(rows) {
    const { protocolVersion } = loadImageLock().lock;
    return createPackagePolicy(rows, { version: DASHMATE_VERSION, protocolVersion });
  }

  async packagePhase(deadline, resolve = resolveUpdateCandidate) {
    const rows = this.planRows ?? [];
    const policy = this.packagePolicy(rows);
    const blocked = preflight(policy, this.signers);
    if (blocked) {
      const { lock } = loadImageLock();
      const closed = rows.find((row) => row.mode === 'on-lock-in' && !openLockIn(row, lock));
      if (closed && blocked.outcome !== 'awaiting-signers') {
        if (!closed.lockIn) { return { outcome: 'lock-in-unknown', blocker: closed.project }; }
        if (closed.lockIn.latest < closed.chainNextEpoch) { return { outcome: 'up-to-date' }; }
        return { ...blocked, blocker: closed.project };
      }
      return blocked;
    }
    const describe = (result) => (policy.scopeBlocker && ['up-to-date', 'outside-policy'].includes(result.outcome)
      ? { ...result, blocker: policy.scopeBlocker } : result);
    if (!this.dryRun) {
      try {
        const result = await installVerifiedPackage({
          mode: 'unattended',
          policy,
          deadline,
          assertLock: () => this.assertLock(),
          authorize: (candidate) => this.authorizePackage(candidate, deadline),
        }, { signers: this.signers });
        return describe(result);
      } catch (error) {
        return packageFailure(error);
      }
    }
    const candidate = await resolve({ installMethod: this.install, policy: policy.scope });
    return describe(previewPackage(candidate, policy));
  }

  assertLock() {
    this.cancellation.signal.throwIfAborted();
  }

  async deferTick({ message, packageResult }) {
    this.assertLock();
    const deferred = { outcome: 'deferred', message, packageResult };
    if (!this.dryRun) {
      if (this.account) {
        const record = await startStatusRecorder(this.invocation(['auto-update', '--phase', 'record']), { env: SUPERVISOR_ENV });
        await record(this.cancellation.signal.aborted ? null : deferred);
      } else if (!this.homeAbsent && fs.existsSync(this.homeDir.getPath())) {
        recordDeferredTick(this.stateFile, deferred);
      }
    }
    this.assertLock();
    this.report({
      mode: 'off', outcome: 'deferred', message, package: packageResult ?? { outcome: 'deferred' }, configs: {},
    });
  }

  async recordTickStatus() {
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
      const status = JSON.parse(input);
      if (status.outcome === 'deferred') {
        recordDeferredTick(this.stateFile, status);
      } else {
        recordPackageFailure(this.stateFile, status.mode, status.packageResult);
      }
    }
  }

  async tick() {
    const deadline = Date.now() + STOP_BUDGET_MS;
    const planDeadline = this.deb ? deadline : Math.min(deadline, Date.now() + 150000);
    const budget = preStopBudget(planDeadline, this.cancellation.signal);
    let plan;
    try {
      plan = await withAbort(budget.signal, async () => (this.deb
        ? this.sharedPlan({ deadline: planDeadline, signal: budget.signal })
        : { mode: await this.plan(budget.signal) }));
    } catch (error) {
      if (error.code !== AUTO_UPDATE_DEADLINE_EXCEEDED) {
        throw error;
      }
      await this.deferTick({ message: 'Could not check running nodes before the automatic update planning deadline.' });
      return;
    } finally {
      budget.dispose();
    }
    const { mode } = plan;
    this.planRows = plan.rows;
    const observations = Object.fromEntries((plan.ownerRows ?? []).map((row) => [row.config, row]));
    this.assertLock();
    const finishRecord = this.account && mode !== 'off' && !this.dryRun
      ? await startStatusRecorder(this.invocation(['auto-update', '--phase', 'record']), { env: SUPERVISOR_ENV })
      : null;
    let packageResult;
    let failed = false;
    try {
      this.assertLock();
      packageResult = mode === 'off' ? { outcome: 'off', message: plan.message, blocker: plan.blocker }
        : await this.packagePhase(deadline);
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

    if (this.deb && !this.dryRun) {
      if (await this.installedVersion() !== (packageResult.outcome === 'upgraded' ? packageResult.version : DASHMATE_VERSION)) {
        throw new Error('Installed package changed before apply.');
      }
    }
    const environment = {
      ...this.environment,
      DASHMATE_AUTO_UPDATE_PACKAGE: JSON.stringify(packageResult),
      DASHMATE_AUTO_UPDATE_LOCK_IN: JSON.stringify(observations),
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
      const deadline = Number(this.environment.DASHMATE_AUTO_UPDATE_DEADLINE ?? (Date.now() + 150000));
      const budget = preStopBudget(deadline, this.cancellation.signal);
      let lease;
      try {
        const options = { hostWide: true, signal: budget.signal, deadline };
        if (phase === 'authorize') {
          lease = await this.holdHomePlan(options);
          this.log(JSON.stringify(lease.plan));
          // The supervisor closes this pipe once the installer has spawned or launch is refused.
          for await (const chunk of process.stdin) {
            if (chunk.length > 0) {
              throw new Error('Unexpected data in the automatic update lease pipe.');
            }
          }
        } else {
          this.log(JSON.stringify(await this.homePlan(options)));
        }
      } catch (error) {
        if (error.code !== AUTO_UPDATE_DEADLINE_EXCEEDED) {
          throw error;
        }
        this.log(JSON.stringify({ deferred: true }));
      } finally {
        lease?.release();
        budget.dispose();
      }
      return;
    }
    if (phase === 'record') {
      await this.recordTickStatus();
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
