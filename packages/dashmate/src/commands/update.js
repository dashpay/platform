import assert from 'node:assert/strict';
import childProcess from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
import { Errors, Flags } from '@oclif/core';
import { asValue } from 'awilix';
import chalk from 'chalk';
import { Listr } from 'listr2';
import graceful from 'node-graceful';
import semver from 'semver';
import { sanitizeOutput } from '../update/upgradePackage.js';
import { exactPrerelease } from '../update/installVerifiedPackage.js';

import {
  DASHMATE_VERSION, NETWORK_LOCAL, NETWORK_MAINNET, NETWORK_TESTNET, OUTPUT_FORMATS, SSL_PROVIDERS,
} from '../constants.js';
import { createDkgWaitTimeoutError, DKG_WAIT_TIMEOUT } from '../core/quorum/waitForDKGWindowPass.js';
import ConfigBaseCommand from '../oclif/command/ConfigBaseCommand.js';
import MuteOneLineError from '../oclif/errors/MuteOneLineError.js';
import printArrayOfObjects from '../printers/printArrayOfObjects.js';
import CertificateUnresolvedError from '../ssl/errors/CertificateUnresolvedError.js';
import readNodeState from '../ssl/readNodeState.js';
import { renderGatewayStartCommand, renderNodeRestartCommand } from '../ssl/renderGatewayRestartCommand.js';
import {
  CERTIFICATE_STATUS, describeStatus, gatewayCannotLoadCertificate,
} from '../ssl/checkGatewayCertificateFactory.js';
import {
  reportUnresolved as reportUnresolved_,
  writeDiagnostics,
} from '../ssl/certificateReporting.js';
import isEnvironmentFlagSet from '../util/isEnvironmentFlagSet.js';
import isInteractiveSession from '../util/isInteractiveSession.js';
import renderConfigFlag from '../util/renderConfigFlag.js';
import { INSTALL_METHODS } from '../update/detectInstallMethod.js';
import restartUpdatedNode, { probeUpdatedNode } from '../update/restartUpdatedNode.js';
import rootApplyHome, { assertTrustedConfiguredLogs } from '../update/rootApplyHome.js';
import {
  sameDaemon, applyDecision, getDkgWaitBudget, inspectRunningVersion, listRunningContainers, MAX_DKG_WAIT_MS,
} from '../update/autoUpdatePhases.js';
import { watchPhaseAbort } from '../update/autoUpdateSupervisor.js';
import { AUTO_UPDATE_DEADLINE_EXCEEDED, createDeadlineError, preStopBudget } from '../update/autoUpdateDeadline.js';
import { AUTO_UPDATE_STATE, recordConfigOutcome, recordRestart } from '../update/autoUpdateState.js';
import { CANDIDATE_STATE } from '../update/resolveUpdateCandidate.js';
import {
  ACTIVATION_REASON, probeHelperRestarted, readHelperImageVersion,
} from '../update/probeActivationState.js';

const APPLY_COMMAND = 'dashmate update --apply';
const AUTO_UPDATE_PULL_TIMEOUT_MS = 30 * 60000;
const AUTO_UPDATE_CLEANUP_TIMEOUT_MS = 5 * 60000;

/**
 * @param {string|undefined} configName
 * @return {string}
 */
function formatApplyCommand(configName) {
  return configName ? `${APPLY_COMMAND} ${renderConfigFlag(configName)}` : APPLY_COMMAND;
}

/**
 * @param {string} question
 * @return {Promise<boolean>}
 */
function confirm(question) {
  const output = process.stderr.isTTY ? process.stderr : process.stdout;
  const prompt = readline.createInterface({ input: process.stdin, output });

  return new Promise((resolve, reject) => {
    prompt.once('SIGINT', () => {
      reject(new Errors.ExitError(130));
      prompt.close();
    });
    prompt.once('close', () => resolve(false));
    prompt.question(`${question} [y/N] `, (answer) => {
      resolve(/^y(es)?$/i.test(answer.trim()));
      prompt.close();
    });
  });
}

/**
 * @param {string} message
 * @return {Promise<void>}
 */
function writeBeforeExit(message) {
  return new Promise((resolve) => {
    process.stderr.write(`${message}\n`, resolve);
  });
}

/**
 * Networks whose certificate has to be publicly trusted. Local and devnet nodes
 * are self-signed by design and disposable.
 */
const GATED_NETWORKS = [NETWORK_MAINNET, NETWORK_TESTNET];

function configDigest(repository) {
  return createHash('sha256').update(fs.readFileSync(repository.configFilePath)).digest('hex');
}

export default class UpdateCommand extends ConfigBaseCommand {
  // The certificate check can obtain a certificate and record the provider that
  // issued it. Apply releases the configuration lock before a restart wait.
  static mutatesConfig = true;

  static description = 'Update node software';

  static flags = {
    ...ConfigBaseCommand.flags,
    'auto-update': Flags.boolean({ hidden: true, dependsOn: ['apply'] }),
    apply: Flags.boolean({
      description: 'apply the installed dashmate version with a DKG-safe restart if needed',
      exclusive: ['upgrade'],
      default: false,
    }),
    prerelease: Flags.string({ dependsOn: ['upgrade'], description: 'install this exact beta or rc from the testing suite' }),
    upgrade: Flags.boolean({
      description: 'upgrade dashmate within its current major version, then apply it',
      exclusive: ['apply'],
      default: false,
    }),
    json: Flags.boolean({ description: 'display JSON output', exclusive: ['format'] }),
    format: Flags.string({
      description: 'display output format',
      default: OUTPUT_FORMATS.PLAIN,
      options: Object.values(OUTPUT_FORMATS),
    }),
    'skip-image-cleanup': Flags.boolean({
      description: 'keep Docker images older than the previous version of each service',
      default: false,
    }),
    'skip-certificate-check': Flags.boolean({
      description: 'skip certificate enforcement. The check still runs and reports.'
        + ' Apply still requires loadable gateway certificate files. Also DASHMATE_SKIP_CERTIFICATE_CHECK',
      default: false,
    }),
    'non-interactive': Flags.boolean({
      description: 'never prompt. The certificate is checked and reported, nothing is obtained or'
        + ' changed. Also DASHMATE_NON_INTERACTIVE. Use CI=0 to prompt on a machine that exports CI',
      default: false,
    }),
  };

  dashmateVersion = DASHMATE_VERSION;

  async parse(...args) {
    const parsed = await super.parse(...args);
    if (parsed.flags.json) { parsed.flags.format = OUTPUT_FORMATS.JSON; }
    return parsed;
  }

  async init() {
    this.handoffEnvironment = { ...process.env };
    const packageFlag = this.argv?.some((arg) => /^--(?:apply|upgrade)(?:=|$)/.test(arg));
    const terminal = process.stdin.isTTY === true && process.stdout.isTTY === true;
    if (packageFlag || terminal) {
      const { flags } = await this.parse(this.constructor);
      this.parsedFlags = flags;
      if (flags['auto-update'] && process.env.DASHMATE_AUTO_UPDATE_CONTROL_PIPE === '1') {
        this.autoUpdateCancellation = new AbortController();
        this.stopWatchingAutoUpdate = watchPhaseAbort(this.autoUpdateCancellation, { pipe: true, signals: false });
      }

      if (flags['auto-update']) {
        this.preStopBudget = preStopBudget(this.autoUpdateDeadline, this.autoUpdateCancellation?.signal);
      }
      const initOptions = {
        loadDotenv: false,
        environment: this.handoffEnvironment,
        ...(this.preStopBudget ? { signal: this.preStopBudget.signal } : {}),
      };

      const expectedVersion = process.env.DASHMATE_EXPECTED_VERSION;
      if (flags.apply && expectedVersion && expectedVersion !== DASHMATE_VERSION) {
        throw new Error(
          `Expected dashmate ${expectedVersion} after package upgrade, but ${DASHMATE_VERSION} started instead.`,
        );
      }

      if ((flags.apply || flags.upgrade || isInteractiveSession({ flags }))
        && (process.geteuid?.() ?? process.getuid?.()) === 0) {
        this.handoffEnvironment.DASHMATE_HOME_DIR = rootApplyHome().home;
        await super.init(initOptions);
        return;
      }

      if (flags['auto-update']) {
        await super.init(initOptions);
        return;
      }
    }

    await super.init();
  }

  get autoUpdateDeadline() {
    const deadline = Number(process.env.DASHMATE_AUTO_UPDATE_DEADLINE ?? (Date.now() + MAX_DKG_WAIT_MS));
    if (!Number.isSafeInteger(deadline) || deadline <= 0) {
      throw new Error('Invalid automatic update deadline.');
    }
    return deadline;
  }

  get isApplying() {
    return this.parsedFlags?.apply || this.parsedFlags?.upgrade || this.applyRequested;
  }

  async catch(error) {
    if (!this.isApplying) {
      await super.catch(error);
    }
  }

  async finally(error) {
    this.stopWatchingAutoUpdate?.();
    this.preStopBudget?.dispose();
    if (!this.isApplying) {
      return super.finally(error);
    }

    let failure = error;
    try {
      await super.finally(error);
    } catch (cleanupError) {
      failure ??= cleanupError;
      if (error) {
        process.stderr.write(`${cleanupError.message}\n`);
      }
    }

    const deferred = this.parsedFlags['auto-update']
      && [DKG_WAIT_TIMEOUT, AUTO_UPDATE_DEADLINE_EXCEEDED].includes(failure?.code);
    const node = {
      config: this.applyConfigName ?? this.parsedFlags.config ?? null,
      ...(failure
        ? { state: deferred ? 'deferred' : 'failed', message: failure.message }
        : this.appliedNode),
    };
    const ok = !failure && process.exitCode === 0;
    process.exitCode = ok ? 0 : 1;

    if (failure) {
      process.stderr.write(`${failure.message}\n`);
    }
    if (this.parsedFlags.format === OUTPUT_FORMATS.JSON) {
      const versionHint = this.parsedFlags.apply
        ? semver.valid(process.env.DASHMATE_UPDATED_FROM)
        : null;
      const previousVersion = versionHint && !semver.eq(versionHint, DASHMATE_VERSION)
        ? versionHint
        : null;
      const packageUpgraded = this.parsedFlags.apply
        && (Boolean(previousVersion) || isEnvironmentFlagSet(process.env.DASHMATE_PACKAGE_UPGRADED));
      this.log(JSON.stringify({
        ok,
        dashmate: {
          version: DASHMATE_VERSION,
          previousVersion,
          ...(this.packageFailure && {
            packageState: this.packageFailure.packageState,
            packageStage: this.packageFailure.stage,
          }),
          package: this.packageOutcome ?? (packageUpgraded ? 'upgraded' : 'not-requested'),
        },
        images: this.appliedImages ?? [],
        node,
      }));
    } else if (!failure) {
      this.log(node.message ?? `Restarted ${node.config} with dashmate ${DASHMATE_VERSION}.`);
    }

    return undefined;
  }

  async applyUpdate(config, {
    docker, dockerCompose, assertPlatformCanStart, checkGatewayCertificate, onPreStopCertificate, flags,
  }) {
    const signal = this.preStopBudget?.signal ?? this.autoUpdateCancellation?.signal;
    signal?.throwIfAborted();
    const repository = this.container.resolve('configFileRepository');
    // Save the authoritative config before rendering. On a lost lock, write
    // preserves a rescue copy and throws before any service file is touched.
    repository.write(this.container.resolve('configFile'));
    this.container.resolve('writeConfigTemplates')(config);
    const savedDigest = configDigest(repository);
    repository.release();
    this.holdsConfigLock = false;

    if (this.pullError) {
      throw this.pullError;
    }
    if (this.pullResult.failed > 0) {
      throw new Error('The node was not restarted because some images failed to pull.');
    }

    const assertGatewayCanStart = ({ beforeStop = false } = {}) => {
      if (!config.get('platform.enable')) {
        return;
      }
      const verdict = checkGatewayCertificate(config);
      if (beforeStop) {
        onPreStopCertificate?.(verdict);
      }
      if (gatewayCannotLoadCertificate(verdict)) {
        throw new Error('The gateway cannot load its certificate files. Repair them before applying the update.');
      }
    };
    let holdsRestartConfigLock = false;
    const homeDir = this.container.resolve('homeDir');
    let recordedRestart = false;
    const deadline = flags['auto-update'] ? this.autoUpdateDeadline : undefined;

    try {
      const result = await restartUpdatedNode(config, {
        docker,
        dockerCompose,
        assertPlatformCanStart,
        assertGatewayCanStart,
        checkConfigBeforeStop: () => {
          // The lease covers the stop and start only. A writer holding it at
          // this point must not make the restart wait past the safe window.
          if (!holdsRestartConfigLock) {
            repository.acquire({ wait: false });
            holdsRestartConfigLock = true;
          }
          let currentDigest;
          try {
            currentDigest = configDigest(repository);
          } catch (e) {
            if (e.code !== 'ENOENT') {
              throw e;
            }
          }
          if (currentDigest !== savedDigest) {
            throw new Error('The configuration changed while preparing the restart. Run dashmate update --apply again.');
          }
        },
        getServiceList: this.container.resolve('getServiceList'),
        homeDir,
        ...(flags['auto-update'] ? {
          recovering: this.recovering,
          dkgSignal: signal,
          dkgTimeoutMs: () => {
            signal?.throwIfAborted();
            const remaining = getDkgWaitBudget(deadline);
            if (remaining <= 0) {
              throw createDkgWaitTimeoutError();
            }
            return remaining;
          },
          onBeforeStop: (boundary, expectedReplicas) => {
            if (!recordedRestart) {
              signal?.throwIfAborted();
              assertTrustedConfiguredLogs(homeDir.getPath(), config.getOptions());
              if (Date.now() >= deadline) {
                throw createDeadlineError();
              }
              if (boundary?.stage === 'stop') {
                recordRestart(homeDir.joinPath(AUTO_UPDATE_STATE), config.getName(), { expectedReplicas });
                recordedRestart = true;
                this.preStopBudget?.dispose();
              }
            }
          },
        } : {}),
        restartNodeTask: this.container.resolve('restartNodeTask'),
        flags,
      });
      if (recordedRestart && result.state === 'restarted' && !this.autoUpdateCancellation?.signal.aborted) {
        recordConfigOutcome(homeDir.joinPath(AUTO_UPDATE_STATE), config.getName(), { outcome: 'restarted' });
      }
      return result;
    } finally {
      if (holdsRestartConfigLock) {
        repository.release();
      }
    }
  }

  async offerUpdate(config, { docker, dockerCompose, candidate, isDeb }) {
    const serviceList = config.get('network') === NETWORK_LOCAL
      ? []
      : this.container.resolve('getServiceList')(config);
    let status;
    try {
      status = await probeUpdatedNode(config, docker, dockerCompose, serviceList);
    } catch (e) {
      process.stderr.write(`Could not check the running helper. ${e.message}\n`);
    }

    const restart = `restart ${config.getName()}? The restart waits for a DKG-safe window.`;
    if (candidate.state === CANDIDATE_STATE.UPDATE_AVAILABLE) {
      const version = candidate.installableVersion;
      const major = semver.major(version);
      const offered = isDeb ? `the newest ${major}.x, currently ${version}` : version;
      const warning = major === semver.major(DASHMATE_VERSION)
        ? ''
        : 'Warning: This upgrades dashmate to a new major version.\n';
      return confirm(`dashmate ${DASHMATE_VERSION} → ${offered} from ${isDeb ? 'apt' : 'npm'}.\n`
        + `${warning}Upgrade dashmate, then ${restart}`);
    }

    if (isDeb && candidate.state === CANDIDATE_STATE.UP_TO_DATE) {
      process.stderr.write('The current apt lists show no newer dashmate. Run dashmate update --upgrade to refresh them.\n');
    }

    if (status?.state === 'skipped') {
      process.stderr.write(`${status.message}\n`);
    }
    if (status === null) {
      this.applyRequested = await confirm(`Apply dashmate ${DASHMATE_VERSION} and ${restart}`);
    }
    return false;
  }

  async handOff(version, flags) {
    const argv = [process.argv[1], 'update', '--apply', '--config', this.applyConfigName];
    if (flags.format) {
      argv.push('--format', flags.format);
    }
    for (const name of ['verbose', 'non-interactive', 'skip-certificate-check', 'skip-image-cleanup']) {
      if (flags[name]) {
        argv.push(`--${name}`);
      }
    }

    let exitCode;
    try {
      exitCode = await new Promise((resolve, reject) => {
        const child = childProcess.spawn(process.execPath, argv, {
          stdio: 'inherit',
          env: {
            ...this.handoffEnvironment,
            DASHMATE_HOME_DIR: path.resolve(this.container.resolve('homeDir').getPath()),
            DASHMATE_UPDATED_FROM: DASHMATE_VERSION,
            DASHMATE_EXPECTED_VERSION: version,
            DASHMATE_PACKAGE_UPGRADED: '1',
          },
        });
        this.applyChild = child;
        child.once('error', reject);
        child.once('exit', resolve);
      });
    } catch {
      await writeBeforeExit(`dashmate is now ${version}; run ${formatApplyCommand(this.applyConfigName)}`);
    }

    this.applyChild = undefined;
    process.exit(exitCode ?? 1);
  }

  reportCandidate(candidate, approvedMajor, configName) {
    if (candidate.state === CANDIDATE_STATE.UNKNOWN) {
      process.stderr.write(`${candidate.message}.\n${candidate.updateInstructions}\nRun ${formatApplyCommand(configName)} after upgrading manually.\n`);
      return 'unknown';
    }
    if (candidate.state === CANDIDATE_STATE.UP_TO_DATE) {
      return 'up-to-date';
    }
    if (semver.major(candidate.installableVersion) !== approvedMajor) {
      process.stderr.write(`Dashmate ${candidate.installableVersion} is available. Install this new major version from a terminal with dashmate update.\n`);
      return 'failed';
    }

    return null;
  }

  async prepareUpdate(config, {
    docker, dockerCompose, explicit, flags, interactive,
  }) {
    const {
      detectInstallMethod, resolveUpdateCandidate, manualPackageUpgrade, upgradePackage,
    } = this.container.resolve('packageUpdater');
    const installMethod = await detectInstallMethod();
    const isDeb = installMethod.method === INSTALL_METHODS.DEB;
    if (flags.prerelease !== undefined) {
      exactPrerelease(flags.prerelease);
      if (!isDeb) { throw new Error('--prerelease requires a .deb installation.'); }
    }
    if (installMethod.method === INSTALL_METHODS.NPM) {
      if (!interactive) { throw new Error('npm upgrades require an interactive terminal.'); }
      process.stderr.write('The npm channel is not signature-verified.\n');
    }
    // Only the terminal offer uses cached apt lists. An explicit deb upgrade can refresh first.
    const candidate = explicit && isDeb ? null : await resolveUpdateCandidate({ installMethod, ...(isDeb ? { policy: 'major' } : {}) });

    if (!explicit && !await this.offerUpdate(config, {
      docker, dockerCompose, candidate, isDeb,
    })) {
      return true;
    }

    this.applyRequested = explicit;
    process.exitCode = 1;
    const approvedMajor = explicit
      ? semver.major(DASHMATE_VERSION)
      : semver.major(candidate.installableVersion);
    const recoveryCommand = formatApplyCommand(config.getName());
    if (!isDeb) {
      this.packageOutcome = this.reportCandidate(candidate, approvedMajor, config.getName());
      if (this.packageOutcome) {
        return explicit;
      }
    }

    assert(!this.container.resolve('configFile').isChanged(), 'Config changed before the package upgrade');
    this.container.resolve('configFileRepository').release();
    this.holdsConfigLock = false;

    // Wait for replacement to finish. Once the apply child exists it owns cancellation.
    graceful.clear();
    ['SIGINT', 'SIGTERM', 'SIGHUP'].forEach((signal) => {
      process.on(signal, () => {
        this.applyChild?.kill(signal);
      });
    });
    if (isDeb) {
      let result;
      try {
        result = await manualPackageUpgrade(approvedMajor, flags.prerelease, { interactive });
      } catch (error) {
        const message = sanitizeOutput(error.message);
        process.stderr.write(`${message}\nRun ${recoveryCommand} after checking the installation.\n`);
        this.packageOutcome = 'failed';
        this.appliedNode = { state: 'failed', message };
        return false;
      }
      this.packageOutcome = result.outcome;
      const failed = ['unknown', 'failed', 'outside-policy', 'deferred'].includes(result.outcome);
      if (failed) {
        this.packageFailure = result;
        process.stderr.write(`${result.message}\n`);
        if (!explicit || result.packageState !== 'unchanged' || !result.installedVersion) {
          this.appliedNode = { state: 'failed', message: result.message };
          return false;
        }
      } else if (result.message) {
        // Report a fallback from an unusable apt source or GitHub feed even when the upgrade went ahead.
        process.stderr.write(`${result.message}\n`);
      }
      if (result.outcome === 'up-to-date' || failed) {
        if (result.installedVersion && result.installedVersion !== DASHMATE_VERSION) {
          const approved = flags.prerelease ? result.installedVersion === flags.prerelease
            : semver.valid(result.installedVersion) && semver.major(result.installedVersion) === approvedMajor
              && !semver.prerelease(result.installedVersion);
          if (!approved) { throw new Error('The concurrently installed version is outside the approved policy.'); }
          await this.handOff(result.installedVersion, flags);
          return false;
        }
        return explicit;
      }
      if (result.outcome !== 'upgraded' || !semver.valid(result.version)) { throw new Error('Unexpected package installer result.'); }
      await this.handOff(result.version, flags);
      return false;
    }

    let installed;
    try {
      installed = await upgradePackage({
        installMethod: installMethod.method,
        version: candidate.installableVersion,
        expectedDebVersion: isDeb ? candidate.packageVersion : null,
        binPath: installMethod.binPath,
        npmGlobalPrefix: installMethod.evidence?.npmGlobalPrefix,
        registryUrl: candidate.details?.registryUrl,
      });
    } catch (e) {
      await writeBeforeExit(`${e.step ?? 'package upgrade'} (package ${e.packageState ?? 'uncertain'})\n`
        + `${e.message}\nRun ${recoveryCommand} after recovering the installation.`);
      process.exit(1);
      return false;
    }

    await this.handOff(installed.version, flags);
    return false;
  }

  reloadConfigForApply(name) {
    const repository = this.container.resolve('configFileRepository');
    repository.acquire();
    this.holdsConfigLock = true;
    const { configFile } = repository.readAndMigrate({}, (migratedConfigs) => {
      migratedConfigs.forEach(this.container.resolve('writeConfigTemplates'));
    });
    const config = configFile.getConfig(name);
    this.container.register({ configFile: asValue(configFile), config: asValue(config) });
    return config;
  }

  /**
   * @param {Object} args
   * @param {Object} flags
   * @param {docker} docker
   * @param {Config} config
   * @param {updateNode} updateNode
   * @param {checkGatewayCertificate} checkGatewayCertificate
   * @param {DockerCompose} dockerCompose
   * @param {RenewalRecordRepository} renewalRecordRepository
   * @param {assertPlatformCanStart} assertPlatformCanStart
   * @param {getConfigProfiles} getConfigProfiles
   * @return {Promise<void>}
   */
  async runWithDependencies(
    args,
    flags,
    docker,
    config,
    updateNode,
    checkGatewayCertificate,
    dockerCompose,
    renewalRecordRepository,
    assertPlatformCanStart,
    getConfigProfiles,
  ) {
    const interactive = isInteractiveSession({ flags });
    if (flags.upgrade || (!flags.apply && interactive)) {
      this.applyConfigName = config.getName();
      if (!await this.prepareUpdate(config, {
        docker, dockerCompose, explicit: flags.upgrade, flags, interactive,
      })) {
        return;
      }
    }

    // Another command could have written config while the package step held no lock.
    const selectedConfig = !this.holdsConfigLock && this.applyRequested
      ? this.reloadConfigForApply(config.getName())
      : config;

    await this.updateNodeSoftware(selectedConfig, {
      flags,
      docker,
      updateNode,
      checkGatewayCertificate,
      // The task captures the config file when it is resolved.
      gatewayCertificateTask: this.container.resolve('gatewayCertificateTask'),
      dockerImageCleanup: this.container.resolve('dockerImageCleanup'),
      dockerCompose,
      renewalRecordRepository,
      assertPlatformCanStart,
      getConfigProfiles,
      interactive,
    });
  }

  /**
   * Whether the images this run was to fetch did not all arrive: none were
   * pulled at all, or one of them failed to download.
   *
   * @return {boolean}
   */
  hasPullFailed() {
    return Boolean(this.pullError) || this.pullResult?.failed > 0;
  }

  /**
   * The dashmate whose helper the node runs, when that one is known to be older
   * than this dashmate; null otherwise.
   *
   * The helper's image is pinned to the dashmate that started the node, so it
   * says which one that was. Only a version known to be older counts. A newer
   * one is not a node to apply this dashmate over, since the restart would take
   * it back to older services; one that cannot be read, is built locally or is
   * not running is left to doctor. A local network is not restarted by
   * --apply, so nothing is read there. Never throws.
   *
   * @param {Config} config
   * @param {Object} options
   * @param {Docker} options.docker
   * @param {DockerCompose} options.dockerCompose
   * @return {Promise<string|null>}
   */
  async readOlderHelperVersion(config, { docker, dockerCompose }) {
    if (config.get('network') === NETWORK_LOCAL) {
      return null;
    }

    const helper = await probeHelperRestarted(config, { dockerCompose, docker });

    if (helper.reason !== ACTIVATION_REASON.HELPER_IMAGE_MISMATCH) {
      return null;
    }

    const running = readHelperImageVersion(helper.runningImage);

    if (running === null || semver.valid(DASHMATE_VERSION) === null
      || !semver.lt(running, DASHMATE_VERSION)) {
      return null;
    }

    return running;
  }

  /**
   * Say that the node still runs services an earlier dashmate started, when
   * this run does not apply the update.
   *
   * The helper runs the dashmate that started the node, and refuses to renew
   * the gateway certificate once a newer dashmate has saved the configuration -
   * which this one has, on reading it. Nothing else here says so: the renewal
   * record describes a failed attempt only until a certificate overtakes it.
   * The running helper's own image is what is read, so a certificate repaired
   * by hand cannot hide it. Nothing here fails the update.
   *
   * @param {Config} config
   * @param {Object} options
   * @param {DockerCompose} options.dockerCompose
   * @param {getConfigProfiles} options.getConfigProfiles
   * @param {boolean} options.isGated - the certificate is enforced on this node
   * @param {boolean} options.isCertificateUnresolved
   * @param {boolean} options.isCertificateUnloadable - the gateway cannot load
   *   its certificate files, which still holds when enforcement was skipped
   * @param {function(): Promise<string|null>} options.readOlderHelper
   * @return {Promise<void>}
   */
  async reportOutdatedHelper(config, {
    dockerCompose, getConfigProfiles, isGated, isCertificateUnresolved, isCertificateUnloadable,
    readOlderHelper,
  }) {
    const running = await readOlderHelper();

    if (running === null) {
      return;
    }

    const isRenewalManaged = isGated
      && config.get('platform.enable') === true
      && config.get('platform.gateway.ssl.enabled') === true
      && [SSL_PROVIDERS.ZEROSSL, SSL_PROVIDERS.LETSENCRYPT]
        .includes(config.get('platform.gateway.ssl.provider'));

    // A risk rather than a certainty: the image tag says which dashmate started
    // the node, not whether that one refuses the configuration - a release
    // before the refusal existed, or a patch release sharing the config
    // format, renews regardless.
    const state = isRenewalManaged
      ? `, so its helper may not be able to renew the gateway certificate until it runs dashmate ${DASHMATE_VERSION}`
      : `, not dashmate ${DASHMATE_VERSION}`;

    // The restart reloads the gateway from the files on disk, and with images
    // missing it has nothing new to start, so it waits for whichever of the two
    // has not happened yet. An image that failed to download is reported as a
    // row rather than thrown, and is as missing as one never fetched.
    // Files the gateway cannot load stop it starting even when enforcement was
    // skipped: a plain restart does not check them, and the apply refuses them.
    const waitsFor = [
      this.hasPullFailed() ? 'the images pull' : null,
      isCertificateUnresolved ? 'the certificate above is repaired' : null,
      !isCertificateUnresolved && isCertificateUnloadable
        ? 'the certificate files are repaired'
        : null,
    ].filter(Boolean);
    const once = waitsFor.length > 0 ? `Once ${waitsFor.join(' and ')}, ` : '';
    const lead = (verb) => (once ? `${once}${verb}` : `${verb[0].toUpperCase()}${verb.slice(1)}`);

    // The update restart refuses a node with a stopped service, so a gateway
    // down beside a running Core is brought back by restarting the whole node
    // instead - which also runs Core on this dashmate, where starting Platform
    // alone would not. Read only now, once there is something to apply.
    const isGatewayStopped = config.get('platform.enable') === true
      && renderGatewayStartCommand(
        config,
        await readNodeState(config, { dockerCompose, getConfigProfiles }),
      ) !== null;

    const steps = isGatewayStopped
      ? `${lead('restart')} the whole node instead: \`${APPLY_COMMAND}\` refuses a node whose gateway`
        + ' is stopped, and a full restart brings the gateway back and runs Core and Platform on'
        + ` dashmate ${DASHMATE_VERSION} together:\n    ${renderNodeRestartCommand(config)}`
      : `${lead('apply')} the update with a DKG-safe restart:`
        + `\n    ${formatApplyCommand(config.getName())}`;

    process.stderr.write(`Node ${config.getName()} still runs services started by dashmate`
      + ` ${running}${state}. ${steps}\n\n`);
  }

  /**
   * Say how to start a gateway that was stopped when a certificate was
   * installed for it, while Core runs.
   *
   * It never received the signal to load the certificate, and beside a
   * running Core neither `dashmate start` nor the certificate brings it back.
   * A stopped node is left alone: the documented upgrade starts it afterwards.
   * With the helper still on an earlier dashmate, the whole node is restarted
   * instead of Platform alone, so Core is not left on the earlier one.
   *
   * @param {Config} config
   * @param {Object} options
   * @param {DockerCompose} options.dockerCompose
   * @param {getConfigProfiles} options.getConfigProfiles
   * @param {function(): Promise<string|null>} options.readOlderHelper
   * @return {Promise<void>}
   */
  async reportStoppedGateway(config, { dockerCompose, getConfigProfiles, readOlderHelper }) {
    const gatewayStart = renderGatewayStartCommand(
      config,
      await readNodeState(config, { dockerCompose, getConfigProfiles }),
    );

    if (gatewayStart === null) {
      return;
    }

    const running = await readOlderHelper();

    const start = running === null
      ? `Start it:\n    ${gatewayStart}`
      : `The node also still runs services started by dashmate ${running}, and starting`
        + ' Platform alone would leave Core on them - restart the whole node, which starts the'
        + ` gateway and runs every service on dashmate ${DASHMATE_VERSION}:`
        + `\n    ${renderNodeRestartCommand(config)}`;

    process.stderr.write('The new certificate was installed, but the gateway is stopped while'
      + ` Core runs, so it is not serving the new certificate. ${start}\n\n`);
  }

  /**
   * Remove the images older than the previous version of each service.
   *
   * Only for an update that fully succeeded: after a failed one the images on
   * the host may be all the node has. The update is done by then, so nothing
   * here fails it, and an automatic one does not wait for Docker for long.
   *
   * @param {DockerImageCleanup} dockerImageCleanup
   * @param {Object} [snapshot] - absent when the cleanup is off or not possible
   * @param {Object} flags
   * @return {Promise<void>}
   */
  async cleanUpImages(dockerImageCleanup, snapshot, flags) {
    if (!snapshot) {
      return;
    }

    const signal = flags['auto-update']
      ? AbortSignal.any([
        AbortSignal.timeout(AUTO_UPDATE_CLEANUP_TIMEOUT_MS),
        this.autoUpdateCancellation?.signal,
      ].filter(Boolean))
      : undefined;

    try {
      const { deleted, skipped } = await dockerImageCleanup.cleanup(snapshot, { signal });
      if (deleted.length > 0 || skipped.length > 0) {
        process.stderr.write(`Docker image cleanup: removed ${deleted.length} old image(s),`
          + ` skipped ${skipped.length} in-use or conflicting image(s).\n`);
      }
    } catch (error) {
      process.stderr.write(`Docker image cleanup warning: ${error.message}\n`);
    }
  }

  async updateNodeSoftware(config, {
    flags, docker, updateNode, checkGatewayCertificate, gatewayCertificateTask, dockerImageCleanup,
    dockerCompose, renewalRecordRepository, assertPlatformCanStart, getConfigProfiles, interactive,
  }) {
    const { format, verbose: isVerbose } = flags;
    if (flags['auto-update']) {
      this.applyConfigName = config.getName();
      this.preStopBudget ??= preStopBudget(this.autoUpdateDeadline, this.autoUpdateCancellation?.signal);
      const { signal } = this.preStopBudget;
      if (!await sameDaemon(docker, process.env, signal)) {
        this.appliedNode = { state: 'deferred', message: 'Could not verify the system Docker daemon.' };
        process.exitCode = 0;
        return;
      }
      const generateEnvs = this.container.resolve('generateEnvs');
      const project = generateEnvs(config).COMPOSE_PROJECT_NAME;
      const running = await listRunningContainers(docker, project, signal);
      const { core, version } = await inspectRunningVersion(running, docker, signal);
      const observations = JSON.parse(process.env.DASHMATE_AUTO_UPDATE_LOCK_IN ?? '{}');
      const decision = await applyDecision(config, project, observations[config.getName()], docker, signal, version, {
        dashmateVersion: this.dashmateVersion,
      });
      this.recovering = decision.recovering;
      if (!core || !version || !decision.allowed) {
        this.appliedNode = { state: 'skipped', message: 'The config no longer needs an automatic update.' };
        process.exitCode = 0;
        return;
      }
    }
    const apply = flags.apply || this.applyRequested;
    if (apply) {
      this.applyConfigName = config.getName();
    }

    const skipCertificateCheck = flags['skip-certificate-check'] === true
      || isEnvironmentFlagSet(process.env.DASHMATE_SKIP_CERTIFICATE_CHECK);

    const isGated = config.get('platform.enable') === true
      && GATED_NETWORKS.includes(config.get('network'));

    // A node whose Platform part is not set up (after `reset --platform
    // --hard`) is set up before it is updated, and setup obtains the
    // certificate. The certificate check is skipped until then: its remedies
    // (an obtain, `ssl obtain`) would configure TLS behind setup's back, and
    // setup would then refuse to run.
    const platformSetupError = apply
      ? await assertPlatformCanStart.findPendingSetup(config, { willRender: true })
      : await assertPlatformCanStart.findPendingSetup(config);

    if (platformSetupError !== null) {
      const heading = platformSetupError.canStart
        ? `Platform setup of ${config.getName()} did not finish`
        : `Platform of ${config.getName()} cannot run yet`;

      process.stderr.write(`${heading}: ${platformSetupError.problem ?? platformSetupError.message}.\n`
        + `${platformSetupError.remedy ?? ''}\n`
        + `${isGated ? 'The gateway certificate check is skipped until then.\n' : ''}\n`);
    }

    // The certificate guidance and the notices after it ask which dashmate the
    // running helper came from, so it is read at most once per run - and only
    // when one of them needs it.
    let olderHelperVersion;
    const readOlderHelper = () => {
      olderHelperVersion ??= this.readOlderHelperVersion(config, { docker, dockerCompose });

      return olderHelperVersion;
    };

    const reportUnresolved = (verdict, obtainAttemptFailed = false) => reportUnresolved_({
      config,
      verdict,
      dockerCompose,
      getConfigProfiles,
      readOlderHelper,
      renewalRecordRepository,
      pull: this.pullResult ?? null,
      obtainAttemptFailed,
      ...(flags['auto-update'] ? {
        signal: AbortSignal.any([AbortSignal.timeout(5000), this.preStopBudget.signal]),
      } : {}),
    });

    // A prompt that leaks past the interactivity guard neither throws nor
    // settles: the event loop simply drains and the process exits 0 with
    // nothing done. Failing closed here turns that silence into an exit code.
    process.exitCode = 1;

    let imageCleanupSnapshot;
    if (!flags['skip-image-cleanup']) {
      try {
        imageCleanupSnapshot = await dockerImageCleanup.prepare({ signal: this.preStopBudget?.signal });
      } catch (error) {
        process.stderr.write(`Docker image cleanup skipped: ${error.message}\n`);
      }
    }

    // Both handlers are attached the moment the pull is created, so the minutes
    // the certificate task may spend at a prompt are not a window in which an
    // unhandled rejection can take the process down. updateNode is async and
    // calls getServiceList synchronously, and docker.pull can throw
    // synchronously inside its executor, so this promise really can reject.
    const automaticPull = flags['auto-update'] ? {
      timeoutMs: AUTO_UPDATE_PULL_TIMEOUT_MS,
      signal: this.preStopBudget?.signal,
    } : null;
    const pulling = automaticPull ? updateNode(config, automaticPull) : updateNode(config);
    const settled = pulling.then(
      (info) => ({ ok: true, info }),
      (error) => ({ ok: false, error }),
    );

    let pullReported = false;

    const reportPull = async () => {
      if (pullReported) {
        return;
      }
      pullReported = true;

      const result = await settled;

      if (!result.ok) {
        // Nothing was fetched at all - not a per-image failure, which resolves
        // as an error row and is reported further down. Retained so it can be
        // raised once the certificate has had its say: returning quietly here
        // hands `update && start` a node whose images were never downloaded,
        // with no exit code for the caller to catch.
        this.pullResult = { ok: false, failed: 0, total: 0 };
        this.pullError = result.error;

        return;
      }

      this.pullResult = {
        ok: true,
        failed: result.info.filter(({ updated }) => updated === 'error').length,
        total: result.info.length,
      };

      const colors = {
        updated: chalk.yellow,
        'up to date': chalk.green,
        'built locally': chalk.gray,
        error: chalk.red,
      };

      const rows = result.info.map(({
        name, title, updated, image, error, note,
      }) => (format === OUTPUT_FORMATS.PLAIN
        ? { Service: title, Image: image, Updated: colors[updated](updated), Note: note ?? '' }
        : {
          name, title, updated, image, error, ...(note && { note }),
        }));
      if (apply && format === OUTPUT_FORMATS.JSON) {
        this.appliedImages = rows;
      } else {
        printArrayOfObjects(rows, format);
      }

      const failedServices = result.info.filter(({ updated }) => updated === 'error');

      if (failedServices.length > 0) {
        const reasons = failedServices
          .map(({ title, image, error }) => `  ${title} (${image}): ${error}`)
          .join('\n');

        // Reported on stderr so machine-readable output on stdout stays parseable
        // eslint-disable-next-line no-console
        console.error(`\nFailed to update ${failedServices.length} of ${result.info.length} images:\n\n${reasons}\n`);
      }
    };

    const tasks = new Listr(
      [
        {
          title: 'Gateway certificate',
          enabled: () => isGated && platformSetupError === null,
          task: gatewayCertificateTask(config, { interactive, skipCertificateCheck }),
        },
        {
          title: 'Update node software',
          task: () => reportPull(),
        },
      ],
      {
        // The certificate task signals an unresolved certificate by throwing,
        // because throwing is the only way to render a listr2 task as failed.
        // Without this the throw would skip the pull report entirely, hiding
        // the table - including any image that failed to download.
        exitOnError: false,
        // Interactivity beats --verbose: the verbose renderer manages no prompt
        // area, and -v is exactly what an operator adds when the check has just
        // failed.
        renderer: (format === OUTPUT_FORMATS.JSON && 'silent')
          || (interactive && 'default')
          || (isVerbose && 'verbose')
          || 'default',
        rendererOptions: {
          showTimer: isVerbose,
          clearOutput: false,
          collapse: false,
          showSubtasks: true,
          removeEmptyLines: false,
        },
      },
    );

    const context = {};

    try {
      await tasks.run(context);
    } finally {
      // Covers what task 2 cannot: an exception from run() itself, or from the
      // reporting path. The guard makes the second call harmless, and the table
      // is rendered before any failure is reported either way.
      await reportPull();
    }

    // listr2 wraps what a task threw, so the sentinel is one level down.
    const errors = (tasks.err ?? []).map((error) => error?.error ?? error);
    const unresolved = errors.find((error) => error instanceof CertificateUnresolvedError);
    const unexpected = errors.find((error) => !(error instanceof CertificateUnresolvedError));

    // Keep the certificate diagnostics separate from the JSON report.
    if (format === OUTPUT_FORMATS.JSON && context.certificate) {
      writeDiagnostics(context.certificate, config, {
        // Not `skipped`: that name belongs to the verdict's list of checks that
        // could not run, and an extra field of the same name overwrites it.
        enforcementSkipped: context.certificateSkipped === true,
        pull: this.pullResult ?? null,
      });
    }

    (context.certificateWarnings ?? []).forEach((warning) => {
      process.stderr.write(`${warning}\n\n`);
    });

    if (context.certificateSkipped) {
      process.stderr.write(`Gateway certificate enforcement was skipped.`
        + ` The check still ran, and the certificate ${describeStatus(context.certificate.status)}.\n\n`);
    }

    if (context.certificateSuccess) {
      process.stderr.write(`${context.certificateSuccess}\n`);
    }

    // Only when a stopped gateway is all that stands between the new
    // certificate and the wire: not when the run failed, a pull included,
    // whose own report comes first. An apply says it only if its restart did
    // not happen - the restart starts the gateway anyway.
    const isStoppedGatewayReportable = context.isGatewayReloadSkipped === true
      && !unresolved && !unexpected && !this.hasPullFailed();

    // Without an apply, a helper on an earlier dashmate is reported below with
    // the restart that brings the gateway back too, so it is not said twice.
    if (isStoppedGatewayReportable && !apply && await readOlderHelper() === null) {
      await this.reportStoppedGateway(config, { dockerCompose, getConfigProfiles, readOlderHelper });
    }

    // A lost lock, a failed reload or a programming error is a real failure and
    // must not be reduced to a certificate message. exitOnError would otherwise
    // have swallowed it.
    if (unexpected) {
      // A pull that fetched nothing renders no table and carries no message of
      // its own - it is raised further down instead. Only one error can be
      // thrown, so without saying it here the operator is told the certificate
      // failed and never learns their images never arrived. One Docker daemon
      // being down produces both at once.
      if (this.pullError) {
        process.stderr.write(`Images could not be pulled: ${this.pullError.message}\n\n`);
      }

      throw unexpected;
    }

    // Printed before either failure is raised, so an operator whose node has
    // both problems still gets the remediation for the one they can act on.
    if (unresolved) {
      await reportUnresolved(
        unresolved.getVerdict(),
        Boolean(context.certificateObtainError),
      );
    }

    if (apply) {
      let preStopCertificate;
      try {
        this.appliedNode = await this.applyUpdate(config, {
          docker,
          dockerCompose,
          assertPlatformCanStart,
          checkGatewayCertificate,
          onPreStopCertificate: isGated && !skipCertificateCheck
            ? (verdict) => { preStopCertificate = verdict; }
            : undefined,
          flags,
        });
      } finally {
        if (preStopCertificate) {
          if (format === OUTPUT_FORMATS.JSON) {
            writeDiagnostics(preStopCertificate, config, {
              phase: 'before-restart', enforcementSkipped: false, pull: this.pullResult ?? null,
            });
          }

          const initialReasons = unresolved?.getVerdict().reasons ?? [];
          if (preStopCertificate.status === CERTIFICATE_STATUS.INVALID
            && (preStopCertificate.reasons.length !== initialReasons.length
              || preStopCertificate.reasons.some(({ code }, index) => code !== initialReasons[index].code))) {
            await reportUnresolved(preStopCertificate);
          } else if (unresolved
            && format !== OUTPUT_FORMATS.JSON
            && preStopCertificate.status !== CERTIFICATE_STATUS.INVALID) {
            process.stderr.write(
              `Gateway certificate re-checked before restart: the certificate ${describeStatus(preStopCertificate.status)}.\n\n`,
            );
          }
        }

        // The restart refuses a node with a stopped service, so a gateway
        // stopped for the repair can be what stopped the apply - and then the
        // command that starts it is the way forward. Not for a certificate the
        // re-check before the restart found broken, whose report comes first.
        if (isStoppedGatewayReportable && this.appliedNode?.state !== 'restarted'
          && preStopCertificate?.status !== CERTIFICATE_STATUS.INVALID) {
          await this.reportStoppedGateway(config, { dockerCompose, getConfigProfiles, readOlderHelper });
        }
      }
      const certificateFailed = preStopCertificate
        ? preStopCertificate.status === CERTIFICATE_STATUS.INVALID
        : unresolved !== undefined;
      const packageFailed = this.packageOutcome === 'unknown' || this.packageOutcome === 'failed';
      process.exitCode = certificateFailed || packageFailed ? 1 : 0;
      if (process.exitCode === 0) {
        await this.cleanUpImages(dockerImageCleanup, imageCleanupSnapshot, flags);
      }

      return;
    }

    // Before either failure is raised, so a muted certificate error cannot
    // swallow it.
    await this.reportOutdatedHelper(config, {
      dockerCompose,
      getConfigProfiles,
      isGated,
      isCertificateUnresolved: unresolved !== undefined,
      isCertificateUnloadable: Boolean(context.certificate
        && gatewayCannotLoadCertificate(context.certificate)),
      readOlderHelper,
    });

    // A pull that fetched nothing is what this command exists to do, so it
    // outranks the certificate: the caller has to see a non-zero exit and the
    // reason, not a muted certificate message.
    if (this.pullError) {
      throw this.pullError;
    }

    if (unresolved) {
      throw new MuteOneLineError(unresolved);
    }

    // An image that failed to download is reported as a row in the table rather
    // than thrown, so the exit code is the only thing that tells a caller apart
    // an update that fetched everything from one that fetched some of it.
    process.exitCode = this.pullResult?.failed > 0 ? 1 : 0;
    if (process.exitCode === 0) {
      await this.cleanUpImages(dockerImageCleanup, imageCleanupSnapshot, flags);
    }
  }
}
