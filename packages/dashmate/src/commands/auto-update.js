import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { Flags } from '@oclif/core';
import { asValue } from 'awilix';
import Docker from 'dockerode';
import lockfile from 'proper-lockfile';
import discoverHomes from '../update/discoverHomes.js';
import { SYSTEM_SOCKET } from '../update/checkDockerAccess.js';
import { runningImageId, recordedImageId } from '../update/pinnedImage.js';
import { debVersionToApplicationVersion } from '../update/debVersion.js';

import BaseCommand from '../oclif/command/BaseCommand.js';
import HomeDir from '../config/HomeDir.js';
import Config from '../config/Config.js';
import { getComposeProjectName } from '../config/generateEnvsFactory.js';
import { DASHMATE_VERSION, OUTPUT_FORMATS } from '../constants.js';
import detectInstallMethod, { INSTALL_METHODS } from '../update/detectInstallMethod.js';
import {
  applyUpdates, combineHomePlans, dockerDaemon, sameDaemon, joinObservations, listRunningContainers, planUpdate,
} from '../update/autoUpdatePhases.js';
import { assertSupportedInstall, AUTO_UPDATE_REQUIREMENTS, hostTimerEnabled } from '../update/autoUpdateScheduler.js';
import {
  AUTO_UPDATE_STATE, INTERRUPTED_RESTART, readState, writeState, recordDeferredTick, recordPackageFailure,
} from '../update/autoUpdateState.js';
import {
  asUser, assertHomeStillAbsent, DEB_DASHMATE, DEB_STATE_DIR, prepareDebStateDirectory,
  readHomePlan, runPlan, spawnPhase, startStatusRecorder, startLeaseHolder,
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
import { AUTO_UPDATE_DEADLINE_EXCEEDED, createDeadlineError, preStopBudget } from '../update/autoUpdateDeadline.js';
import withAbort from '../util/withAbort.js';

// Keep three quarters of an hour for stop and start after the last safe stop boundary.
const STOP_BUDGET_MS = 5 * 3600000;

export default class AutoUpdateCommand extends BaseCommand {
  static description = 'Check for and apply enrolled automatic updates';

  static flags = {
    'all-homes': Flags.boolean({ description: 'check every home on this Debian host', exclusive: ['user', 'phase'] }),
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

    if ((flags.user !== undefined || flags['all-homes']) && !this.root) {
      throw new Error('Selecting homes requires root on a Linux .deb installation.');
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

    if (flags['all-homes']) {
      if (override !== undefined) { throw new Error('--all-homes excludes DASHMATE_HOME_DIR.'); }
      return;
    }
    if (flags.user !== undefined && flags.user !== 'root') { return; }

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

  async homePlan({ home = this.homeDir, hostWide = false, signal, container, deadline } = {}) {
    const { configs, projectId } = home ? readAutoUpdateConfigs(home) : { configs: [] };
    const services = container ?? await this.createContainer(this.environment, { signal });
    const docker = services.resolve('docker');
    const project = (config) => getComposeProjectName(projectId, config.getName());
    const daemon = await dockerDaemon(docker, signal);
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
      daemon,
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

  timerEnabled() {
    return hostTimerEnabled();
  }

  discover(signal, authorize) {
    const requested = this.parsedFlags['all-homes'] ? undefined : {
      name: this.parsedFlags.user ?? 'root', override: this.environment.DASHMATE_HOME_DIR,
    };
    return discoverHomes({ signal, requested, authorize });
  }

  systemDocker = new Docker({ socketPath: SYSTEM_SOCKET, timeout: 10000 });

  hostDaemon(signal) {
    return dockerDaemon(this.systemDocker, signal);
  }

  async inventory(signal) {
    const containers = await listRunningContainers(this.systemDocker, undefined, signal);
    return containers.map(({ Labels }) => Labels?.['com.docker.compose.project'])
      .filter((project) => project?.startsWith('dashmate_'));
  }

  // Checking a home reads all of it synchronously, so a stuck mount inside it
  // blocks the reading process. Root's home gets its own process as well, which
  // keeps the supervisor able to end the wait and move on to the other homes.
  async readHostHome(entry, { authorize, signal, deadline }) {
    const args = ['auto-update', '--phase', authorize ? 'authorize' : 'plan'];
    const invocation = asUser(entry.account, args, {
      DASHMATE_HOME_DIR: entry.path, DASHMATE_AUTO_UPDATE_DEADLINE: String(deadline),
    });
    return authorize ? startLeaseHolder(invocation, { signal, homePath: entry.path })
      : { plan: await runPlan(invocation, { signal }) };
  }

  async sharedPlan({ deadline, signal, leases }) {
    const authorize = Boolean(leases);
    const homes = await this.discover(signal, authorize);
    let refusal;
    const noteFailure = (entry, error) => {
      const location = entry.path ? ` (${entry.path})` : '';
      const message = `Could not check Dashmate home for ${entry.name}${location}: ${error.message}`;
      process.stderr.write(`${message}\n`);
      if (entry.requested || (authorize && entry.silent)) { this.requestFailure = message; }
      if ((!refusal && (entry.explicit || entry.requested)) || (entry.silent && !this.refusedHome?.silent)) {
        refusal = message;
        this.refusedHome = entry;
      }
    };
    for (const entry of homes) {
      if (entry.error) { noteFailure(entry, entry.error); }
    }
    const blocker = () => this.refusedHome && `The home of ${this.refusedHome.name}`;
    if ((authorize && this.refusedHome?.silent) || homes.every((home) => home.error)) {
      return { mode: 'off', rows: [], message: refusal, blocker: blocker() };
    }
    const daemon = await this.hostDaemon(signal);
    if (!daemon || (authorize && daemon !== this.daemon)) {
      throw new Error('Could not verify the system Docker daemon.');
    }
    this.daemon = daemon;
    const plans = [];
    const candidates = homes.filter((entry) => {
      if (entry.error) { return false; }
      if (!this.failedHomes.has(entry.id)) { return true; }
      if (entry.explicit) {
        refusal ??= `Registered Dashmate home for ${entry.name} failed planning.`;
        this.refusedHome ??= entry;
      }
      return false;
    });
    for (const [index, entry] of candidates.entries()) {
      signal.throwIfAborted();
      const remaining = candidates.length - index;
      const now = Date.now();
      const share = authorize ? Math.min(10000, Math.floor((deadline - now - 15000) / remaining)) : 150000;
      const limit = Math.min(deadline, now + share);
      // Stop the response timer as soon as a plan arrives. Only the shared
      // deadline can cancel a lease that has already reported.
      const budget = preStopBudget(limit, signal);
      try {
        const result = await withAbort(budget.signal, () => this.readHostHome(entry, {
          authorize, signal: budget.signal, deadline: authorize ? deadline : limit,
        }));
        const { plan } = result;
        if (plan.daemon !== daemon || plan.homeAbsent) {
          await result.release?.();
          throw new Error('Missing home or different Docker daemon.');
        }
        leases?.push(result);
        plans.push(plan);
        if (!authorize) {
          this.planned.set(entry.id, { ...entry, plan });
        } else {
          const prior = this.planned.get(entry.id);
          if (prior?.name === entry.name && prior.path === entry.path) { this.leased.add(entry.id); }
        }
      } catch (error) {
        signal.throwIfAborted();
        noteFailure(entry, error);
        if (!authorize) { this.failedHomes.add(entry.id); }
      } finally {
        budget.dispose();
      }
    }
    let running;
    try {
      running = await this.inventory(signal);
    } catch {
      signal.throwIfAborted();
      // Without an inventory we cannot replace the package. Homes that
      // verified their own daemon can still apply an installed release.
      refusal ??= 'Could not list running projects on the system Docker daemon.';
      running = [];
    }
    const allowUnknown = this.environment.DASHMATE_AUTO_UPDATE_ALLOW_SHARED_PACKAGE === '1';
    const combined = combineHomePlans(plans, allowUnknown, running);
    if (refusal) {
      return { ...combined, mode: 'off', message: refusal, blocker: blocker() ?? combined.blocker };
    }
    return combined;
  }

  async authorizePackage(candidate, deadline) {
    if (!candidate.metadata) { return null; }
    if (!this.timerEnabled()) { return null; }
    this.leased = new Set();
    const planDeadline = Math.min(deadline, Date.now() + 60000);
    const budget = preStopBudget(planDeadline, this.cancellation.signal);
    const leases = [];
    let releasing;
    const release = () => {
      budget.dispose();
      budget.signal.removeEventListener('abort', release);
      releasing ??= Promise.allSettled(leases.map(async (lease) => lease.release()));
      return releasing;
    };
    budget.signal.addEventListener('abort', release, { once: true });
    try {
      const { mode, rows, message, blocker } = await withAbort(budget.signal, () => this.sharedPlan({
        deadline: planDeadline, signal: budget.signal, leases,
      }));
      if (message) { this.authorizationRefusal = { message, blocker }; }
      const policy = this.packagePolicy(joinObservations(rows, this.planRows));
      if (mode !== 'off' && policy?.permits(candidate.metadata, candidate.reason === 'package-rebuild-available')) {
        return {
          mode,
          release,
          assertHeld: () => {
            budget.signal.throwIfAborted();
            if (Date.now() >= planDeadline) { throw createDeadlineError(); }
            if (!this.timerEnabled()) {
              throw Object.assign(new Error('dashmate-auto-update.timer is disabled. Skipping the package update.'), {
                outcome: 'deferred',
              });
            }
            try {
              leases.forEach((lease) => lease.assertHeld());
            } catch (error) {
              throw Object.assign(new Error(error.message, { cause: error }), { outcome: 'deferred' });
            }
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

  async runApply(name, deadline) {
    const invocation = {
      file: DEB_DASHMATE,
      args: ['update', '--apply', `--config=${name}`, '--non-interactive', '--format', 'json', '--auto-update'],
    };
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
      if (services.configs.length && !await sameDaemon(services.docker, this.environment, budget.signal)) {
        await this.deferTick({
          message: 'Could not verify the system Docker daemon.',
          packageResult,
        });
        return;
      }
    } catch (error) {
      if (error.code !== AUTO_UPDATE_DEADLINE_EXCEEDED) {
        throw error;
      }
      await this.deferTick({ message: error.message, packageResult });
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
        : `Auto-update${status.mode === 'off' ? '' : ` ${status.mode}`} · ${status.outcome}`);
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
    const failed = ['failed', INTERRUPTED_RESTART, 'unknown', 'drive-outdated'].includes(status.outcome);
    process.exitCode = failed || (this.parsedFlags['all-homes'] && this.refusedHome) ? 1 : 0;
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
    if (!this.dryRun && !this.homeAbsent && fs.existsSync(this.homeDir.getPath())) {
      recordDeferredTick(this.stateFile, {
        message,
        packageResult: packageResult?.outcome === 'off' ? undefined : packageResult,
      });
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

  rotationFile = path.join(DEB_STATE_DIR, 'homes.json');

  eligible() {
    return [...this.planned.values()].filter(({ id }) => !this.leased || this.leased.has(id));
  }

  homePhase(entry, phase, args = [], extra = {}) {
    const environment = {
      ...SUPERVISOR_ENV,
      ...extra,
      DASHMATE_HOME_DIR: entry.path,
      DASHMATE_AUTO_UPDATE_DAEMON: this.daemon,
    };
    const argv = ['auto-update', '--phase', phase, ...args];
    return entry.name === 'root'
      ? { invocation: { file: DEB_DASHMATE, args: argv }, env: environment }
      : { invocation: asUser(entry.account, argv, environment), env: SUPERVISOR_ENV };
  }

  recorder(entry) {
    const { invocation, env } = this.homePhase(entry, 'record');
    return startStatusRecorder(invocation, { env });
  }

  async applyHome(entry, result, deadline) {
    const { invocation, env } = this.homePhase(entry, 'apply', [
      '--format', this.parsedFlags.format, ...(this.dryRun ? ['--dry-run'] : []),
    ], {
      ...(this.refusedHome?.silent && { DASHMATE_AUTO_UPDATE_SILENT_HOME: '1' }),
      DASHMATE_AUTO_UPDATE_PACKAGE: JSON.stringify(result),
      DASHMATE_AUTO_UPDATE_LOCK_IN: JSON.stringify(entry.observations),
      DASHMATE_AUTO_UPDATE_DEADLINE: String(deadline),
    });
    const { code } = await spawnPhase(invocation, { env, signal: this.cancellation.signal });
    return code;
  }

  async hostPackage(plan, deadline) {
    const { mode, message, blocker } = plan;
    if (this.refusedHome) { return { outcome: 'deferred', message, blocker }; }
    if (mode === 'off' || !this.timerEnabled()) { return { outcome: 'off', message, blocker }; }
    const recorders = [];
    let failure;
    try {
      if (!this.dryRun) {
        for (const entry of this.planned.values()) {
          if (!entry.plan.rows.length) { continue; }
          try {
            recorders.push({ entry, finish: await this.recorder(entry) });
          } catch (error) {
            // Still count this home's policy and recheck it under lease, but skip its apply.
            this.planned.delete(entry.id);
            const note = `Could not start the status recorder for ${entry.name}: ${error.message}`;
            process.stderr.write(`${note}\n`);
            if (entry.requested) { this.requestFailure = note; }
          }
        }
      }
      this.assertLock();
      if (!this.timerEnabled()) { return { outcome: 'off' }; }
      if (Date.now() >= deadline) { return { outcome: 'deferred', message: 'The update window has ended.' }; }
      const result = await this.packagePhase(deadline);
      this.assertLock();
      if (this.authorizationRefusal) { Object.assign(result, this.authorizationRefusal); }
      if (this.refusedHome && result.packageState === PACKAGE_STATE.UNCHANGED
        && ['outside-policy', 'unknown'].includes(result.outcome)) {
        result.outcome = 'deferred';
      }
      if (result.outcome === 'failed'
        || (result.outcome === 'unknown' && result.packageState !== PACKAGE_STATE.UNCHANGED)) {
        failure = result;
        this.report({ mode, outcome: 'failed', package: result, configs: {} });
        return null;
      }
      return result;
    } finally {
      const eligible = new Set(this.eligible());
      const results = await Promise.allSettled(recorders.map(async ({ entry, finish }) => (
        finish(failure && eligible.has(entry) ? { mode: entry.plan.mode, packageResult: failure } : null)
      )));
      results.forEach((result, index) => {
        if (result.status === 'rejected') {
          const { name } = recorders[index].entry;
          process.stderr.write(`Could not finish the status recorder for ${name}: ${result.reason.message}\n`);
        }
      });
    }
  }

  async tick() {
    const deadline = Date.now() + STOP_BUDGET_MS;
    this.planned = new Map();
    this.failedHomes = new Set();
    this.leased = undefined;
    this.requestFailure = undefined;
    this.authorizationRefusal = undefined;
    this.refusedHome = undefined;
    const all = this.parsedFlags['all-homes'];
    const budget = preStopBudget(deadline, this.cancellation.signal);
    let plan;
    try {
      if (all && !this.timerEnabled()) {
        plan = { mode: 'off', rows: [] };
      } else {
        plan = await withAbort(budget.signal, () => this.sharedPlan({ deadline, signal: budget.signal }));
      }
    } catch (error) {
      if (error.code !== AUTO_UPDATE_DEADLINE_EXCEEDED) { throw error; }
      this.report({ mode: 'off', outcome: 'deferred', message: error.message, package: { outcome: 'deferred' }, configs: {} });
      return;
    } finally {
      budget.dispose();
    }
    if (this.requestFailure) { throw new Error(this.requestFailure); }
    this.assertLock();
    this.planRows = plan.rows;
    let offset = 0;
    for (const entry of this.planned.values()) {
      const rows = plan.rows.slice(offset, offset + entry.plan.rows.length);
      entry.observations = Object.fromEntries(rows.map((row) => [row.config, row]));
      offset += rows.length;
    }
    const packageResult = await this.hostPackage(plan, deadline);
    if (!packageResult) { return; }
    const homes = this.eligible().filter((entry) => all || entry.requested);
    if (!all && !homes.length) { throw new Error(this.requestFailure ?? 'The requested home could not be verified.'); }
    if (!homes.length) {
      this.report({ mode: plan.mode, outcome: packageResult.outcome, package: packageResult, configs: {} });
      return;
    }
    if (!this.dryRun && await this.installedVersion() !== (packageResult.outcome === 'upgraded'
      ? packageResult.version : DASHMATE_VERSION)) {
      throw new Error('Installed package changed before apply.');
    }
    if (all && !this.dryRun && this.timerEnabled()) {
      const { next } = readState(this.rotationFile);
      const first = homes.findIndex(({ id }) => id === next);
      if (first > 0) { homes.push(...homes.splice(0, first)); }
      writeState(this.rotationFile, { next: (homes[1] ?? homes[0]).id });
    }
    let code = all && this.refusedHome ? 1 : 0;
    for (const home of homes) {
      this.assertLock();
      if (all && !this.timerEnabled()) { break; }
      try {
        code = Math.max(code, await this.applyHome(home, packageResult, deadline));
      } catch (error) {
        this.assertLock();
        if (!all) { throw error; }
        this.report({
          mode: home.plan.mode,
          outcome: 'failed',
          message: `Could not start apply for ${home.name}: ${error.message}`,
          package: packageResult,
          configs: {},
        });
        code = Math.max(code, 1);
      }
    }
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
        const options = { signal: budget.signal, deadline };
        if (phase === 'authorize') {
          lease = await this.holdHomePlan(options);
          this.log(JSON.stringify(lease.plan));
          // The parent holds the pipe open during staging. Exit on lock loss
          // so its launch guard also sees a compromised delegated lease.
          const monitor = setInterval(() => {
            try {
              lease.assertHeld();
            } catch (error) {
              process.stdin.destroy(error);
            }
          }, 100);
          try {
            for await (const chunk of process.stdin) {
              if (chunk.length > 0) { throw new Error('Unexpected data in the automatic update lease pipe.'); }
            }
          } finally {
            clearInterval(monitor);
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
      if (phase === 'plan') {
        // The supervisor waits for this child to exit. Flush the reply first,
        // then exit even if gRPC is still trying to connect to Drive.
        await new Promise((resolve) => { process.stdout.write('', resolve); });
        this.exit(0);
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
        this.log('Another Dashmate automatic update is running.');
        process.exitCode = 0;
        return;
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
