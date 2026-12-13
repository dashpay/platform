import semver from 'semver';
import { pinnedImage } from './pinnedImage.js';
import {
  DASHMATE_VERSION, NETWORK_LOCAL, NETWORK_MAINNET, NETWORK_TESTNET,
} from '../constants.js';
import withAbort from '../util/withAbort.js';
import { AUTO_UPDATE_DEADLINE_EXCEEDED, preStopBudget } from './autoUpdateDeadline.js';
import { parseVersion } from '../util/remoteInput.js';
import { AUTO_UPDATE_MODES, isUpdateWithinPolicy } from './autoUpdatePolicy.js';
import {
  checkSoak, getRecoveryMessage, INTERRUPTED_RESTART, readState, recordConfigOutcome, writeState,
} from './autoUpdateState.js';
import { INSTALL_METHODS } from './detectInstallMethod.js';
import { PACKAGE_LAUNCH_REFUSED, PACKAGE_STATE } from './upgradePackage.js';
import { CANDIDATE_STATE } from './resolveUpdateCandidate.js';

export const MAX_DKG_WAIT_MS = 4 * 3600000;

export function getDkgWaitBudget(deadline, now = Date.now()) {
  return Math.max(0, Math.min(MAX_DKG_WAIT_MS, deadline - now));
}

export function isEnrolled(config) {
  return config.get('network') !== NETWORK_LOCAL
    && AUTO_UPDATE_MODES.slice(1).includes(config.get('dashmate.autoUpdate.mode'));
}

function getEffectiveMode(configs) {
  const enrolled = configs.filter(isEnrolled).map((config) => config.get('dashmate.autoUpdate.mode'));
  return AUTO_UPDATE_MODES.find((option) => enrolled.includes(option)) ?? 'off';
}

export async function planUpdate(configs, listContainers, { checkOptOutsWhenOff = false, signal } = {}) {
  signal?.throwIfAborted();
  const mode = getEffectiveMode(configs);
  if (mode === 'off' && !checkOptOutsWhenOff) {
    return { mode, packageMode: mode };
  }

  const optOuts = configs.filter((config) => [NETWORK_MAINNET, NETWORK_TESTNET].includes(config.get('network'))
    && config.get('dashmate.autoUpdate.mode') === 'off');

  try {
    const running = await Promise.all(optOuts.map((config) => listContainers(config)));
    if (running.some((containers) => containers.length > 0)) {
      return { mode, packageMode: 'off', veto: true, message: 'A running mainnet or testnet config has auto-update off.' };
    }
  } catch {
    signal?.throwIfAborted();
    return { mode, packageMode: 'off', veto: true, message: 'Could not check opted-out nodes in Docker.' };
  }

  return { mode, packageMode: mode };
}

export function combineHomePlans(plans, allowSharedPackage = false) {
  const [owner] = plans;
  if (owner.mode === 'off') {
    return { mode: 'off' };
  }
  if (plans.some(({ veto }) => veto)) {
    return { mode: 'off', message: 'A running or opted-out Dashmate home vetoed the shared package upgrade.' };
  }

  const known = new Set(plans.flatMap(({ projects }) => projects));
  const unknown = plans.some((plan) => plan.unknown || plan.foreign.some((project) => !known.has(project)));
  if (unknown && !allowSharedPackage) {
    return { mode: 'off', message: 'A running Dashmate home has no verified policy for the shared Debian package.' };
  }
  return { mode: AUTO_UPDATE_MODES.slice(1).find((mode) => plans.some((plan) => plan.mode === mode)) };
}

export function listRunningContainers(docker, project, signal) {
  return withAbort(signal, () => docker.listContainers({
    ...(signal ? { abortSignal: signal } : {}),
    filters: { label: [project ? `com.docker.compose.project=${project}` : 'com.docker.compose.project'], status: ['running'] },
  })).then((containers) => containers.filter(({ Labels }) => (
    Labels?.['com.docker.compose.oneoff']?.toLowerCase() !== 'true'
  )));
}

export async function inspectRunningVersion(containers, docker, signal) {
  const service = (container) => container.Labels?.['com.docker.compose.service'];
  const core = containers.some((container) => service(container) === 'core');
  const helpers = containers.filter((container) => service(container) === 'dashmate_helper');
  if (!core || helpers.length !== 1) {
    return { core, version: null };
  }

  const [helper] = helpers;
  const readTag = (image) => {
    const pin = pinnedImage(image);
    if (pin) { return pin.repository === 'dashpay/dashmate-helper' ? parseVersion(pin.tag) : null; }
    return parseVersion(/^(?:docker\.io\/)?dashpay\/dashmate-helper:([^@]+)$/.exec(image)?.[1]);
  };
  const version = readTag(helper.Image);
  if (version || !docker || !helper.Id) {
    return { core, version };
  }

  // Docker may list an image ID or digest after its tag has been moved.
  const container = docker.getContainer(helper.Id);
  const inspectOptions = signal ? [{ abortSignal: signal }] : [];
  const inspected = await withAbort(signal, () => container.inspect(...inspectOptions));
  return { core, version: readTag(inspected.Config?.Image) };
}

export async function updatePackage({
  updater, installMethod, mode, seenFile, dryRun = false, assertLock = () => {}, authorize, deadline,
}) {
  const deb = installMethod.method === INSTALL_METHODS.DEB;
  let candidate;
  let replacing = false;
  try {
    const rootAccess = deb && !dryRun ? await updater.ensureRootAccess() : null;
    if (deb && !dryRun) {
      const refresh = await updater.refreshAptLists({ rootAccess });
      if (refresh.state !== 'refreshed') {
        return { outcome: 'unknown', packageState: PACKAGE_STATE.UNCHANGED, message: refresh.message };
      }
    }

    candidate = await updater.resolveUpdateCandidate({ installMethod, policy: mode });
    const newerOutsidePolicy = candidate.details?.newerOutsidePolicy ?? null;
    if (candidate.state !== CANDIDATE_STATE.UPDATE_AVAILABLE) {
      return {
        outcome: candidate.state, packageState: PACKAGE_STATE.UNCHANGED, message: candidate.message, newerOutsidePolicy,
      };
    }

    assertLock();
    if (!checkSoak(seenFile, candidate, { dryRun })) {
      return { outcome: 'soaking', message: `Soaking Dashmate ${candidate.installableVersion} for six hours.`, newerOutsidePolicy };
    }

    if (dryRun) {
      return { outcome: 'update-available', message: candidate.message, newerOutsidePolicy };
    }

    assertLock();
    const remaining = deadline === undefined ? 30 * 60000 : deadline - Date.now();
    if (remaining <= 0) {
      return { outcome: 'deferred', message: 'The tick ran out of time before package installation.', newerOutsidePolicy };
    }
    replacing = true;
    await updater.upgradePackage({
      installTimeoutMs: Math.min(30 * 60000, remaining),
      ...(authorize ? { authorizeBeforeLaunch: () => authorize(candidate) } : {}),
      installMethod: installMethod.method,
      version: candidate.installableVersion,
      expectedDebVersion: deb ? candidate.packageVersion : null,
      binPath: installMethod.binPath,
      npmGlobalPrefix: installMethod.evidence?.npmGlobalPrefix,
      registryUrl: candidate.details?.registryUrl,
      rootAccess,
    });
    return { outcome: 'upgraded', newerOutsidePolicy };
  } catch (error) {
    let outcome = replacing ? 'failed' : 'unknown';
    if (error.code === PACKAGE_LAUNCH_REFUSED) {
      outcome = 'outside-policy';
    } else if (error.code === AUTO_UPDATE_DEADLINE_EXCEEDED) {
      outcome = 'deferred';
    }
    return {
      outcome,
      packageState: replacing ? (error.packageState ?? PACKAGE_STATE.UNCERTAIN) : PACKAGE_STATE.UNCHANGED,
      message: error.message,
      newerOutsidePolicy: candidate?.details?.newerOutsidePolicy ?? null,
    };
  }
}

export async function applyUpdates(configs, {
  listContainers, docker, runApply, verifyRecovered = async () => false,
  stateFile, packageResult, dryRun, deadline, now = Date.now, signal,
}) {
  signal?.throwIfAborted();
  const status = {
    lastTickAt: new Date().toISOString(),
    mode: getEffectiveMode(configs),
    outcome: packageResult.outcome,
    installedVersion: DASHMATE_VERSION,
    newerOutsidePolicy: packageResult.newerOutsidePolicy ?? null,
    package: packageResult,
    configs: Object.create(null),
  };
  if (status.outcome === 'off' && status.mode !== 'off') {
    status.outcome = 'package-skipped';
  }
  const previous = readState(stateFile);
  const previousConfigs = previous.configs ?? {};
  const isRecovering = (name) => Object.hasOwn(previousConfigs, name)
    && previousConfigs[name].outcome === INTERRUPTED_RESTART;
  const eligible = configs.filter((config) => isRecovering(config.getName()) || isEnrolled(config));
  const start = Math.max(0, eligible.findIndex((config) => config.getName() === previous.nextConfig));
  const ordered = [...eligible.slice(start), ...eligible.slice(0, start)];
  const deferred = [];
  for (const [index, config] of ordered.entries()) {
    signal?.throwIfAborted();
    const name = config.getName();
    const marker = isRecovering(name) ? previousConfigs[name] : null;
    const recovery = (saved, running) => {
      const observation = running ? {
        stopped: running.length === 0,
        coreRunning: running.some(({ Labels }) => Labels?.['com.docker.compose.service'] === 'core'),
      } : {};
      const result = { ...saved, ...observation };
      return {
        ...result,
        message: getRecoveryMessage(name, { ...result, masternode: config.get('core.masternode.enable') === true }),
      };
    };

    let apply;
    let containers;
    const budget = preStopBudget(dryRun ? undefined : deadline, signal, now);
    try {
      containers = await withAbort(budget.signal, () => listContainers(config, budget.signal));
      const { core, version } = await inspectRunningVersion(containers, docker, budget.signal);
      const target = marker && (parseVersion(marker.targetVersion) ?? DASHMATE_VERSION);
      const recovered = marker && core && version && semver.gte(version, target)
        && await withAbort(budget.signal, () => (
          verifyRecovered(config, containers, budget.signal, marker.expectedReplicas)
        ));
      if (marker && !recovered) {
        apply = recovery(marker, containers);
      } else {
        if (recovered && !dryRun) {
          budget.signal?.throwIfAborted();
          recordConfigOutcome(stateFile, name, { outcome: 'up-to-date' });
        }
        if (!core) {
          apply = { outcome: 'not-running' };
        } else if (!version) {
          apply = { outcome: 'unknown', message: 'Could not read the running Dashmate helper version.' };
        } else if (isEnrolled(config)
          && isUpdateWithinPolicy(version, DASHMATE_VERSION, config.get('dashmate.autoUpdate.mode'))) {
          budget.signal?.throwIfAborted();
          apply = dryRun ? { outcome: 'apply-available' } : await runApply(name, deadline);
          if (apply.outcome === 'deferred') {
            deferred.push(name);
          }
        } else {
          apply = { outcome: semver.eq(version, DASHMATE_VERSION) ? 'up-to-date' : 'outside-policy' };
        }
      }
    } catch (error) {
      if (error.code === AUTO_UPDATE_DEADLINE_EXCEEDED) {
        status.configs[name] = marker ?? { outcome: 'deferred', message: error.message };
        deferred.push(name);
        for (const pending of ordered.slice(index + 1)) {
          const pendingName = pending.getName();
          if (Object.hasOwn(previousConfigs, pendingName)) {
            status.configs[pendingName] = previousConfigs[pendingName];
          }
        }
        break;
      }
      apply = marker
        ? recovery(marker, containers)
        : { outcome: 'failed', message: error.message };
    } finally {
      budget.dispose();
    }

    signal?.throwIfAborted();

    if (!dryRun && apply.outcome === 'failed' && !apply.restarted) {
      const { configs: journal } = readState(stateFile);
      if (journal && Object.hasOwn(journal, name) && journal[name].outcome === INTERRUPTED_RESTART) {
        apply = recovery(journal[name]);
      }
    }
    status.configs[name] = apply;
  }

  const first = ordered[0]?.getName();
  status.nextConfig = deferred.find((name) => name !== first) ?? deferred[0] ?? null;
  const outcomes = Object.values(status.configs).map(({ outcome }) => outcome);
  if (outcomes.includes('failed') || status.outcome === 'failed') {
    status.outcome = 'failed';
  } else if (outcomes.includes(INTERRUPTED_RESTART)) {
    status.outcome = INTERRUPTED_RESTART;
  } else if (status.outcome === 'unknown' || outcomes.includes('unknown')) {
    status.outcome = 'unknown';
  } else if (outcomes.includes('deferred')) {
    status.outcome = 'deferred';
  } else if (outcomes.includes('restarted')) {
    status.outcome = 'applied';
  }

  signal?.throwIfAborted();
  if (!dryRun) {
    writeState(stateFile, {
      ...readState(stateFile), ...status, deferredBeforeConfigChecks: false, message: undefined,
    });
  }
  return status;
}
