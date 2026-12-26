import semver from 'semver';
import { loadImageLock } from './images/lock.js';
import probeLockIn, { driveSettings, sameDrive, validObservation } from './probeLockIn.js';
import { chainObservations } from './packagePolicy.js';
import { pinnedImage } from './pinnedImage.js';
import {
  DASHMATE_VERSION, NETWORK_LOCAL, NETWORK_MAINNET, NETWORK_TESTNET,
} from '../constants.js';
import withAbort from '../util/withAbort.js';
import { AUTO_UPDATE_DEADLINE_EXCEEDED, preStopBudget } from './autoUpdateDeadline.js';
import { parseVersion } from '../util/remoteInput.js';
import { AUTO_UPDATE_MODES, isStepAllowed } from './autoUpdatePolicy.js';
import {
  getRecoveryMessage, INTERRUPTED_RESTART, readState, recordConfigOutcome, writeState,
} from './autoUpdateState.js';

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

export async function planUpdate(configs, listContainers, {
  signal, docker, project = (config) => config.getName(), inspectOnly, saved = {}, deadline, probe = probeLockIn,
} = {}) {
  signal?.throwIfAborted();
  const relevant = configs.filter((config) => isEnrolled(config)
    || [NETWORK_MAINNET, NETWORK_TESTNET].includes(config.get('network')));
  let running;
  try {
    const lists = await Promise.all(relevant.map((config) => listContainers(config)));
    running = relevant.filter((_, i) => lists[i].length > 0);
  } catch {
    signal?.throwIfAborted();
    return { mode: 'off', packageMode: 'off', rows: [], veto: true, message: 'Could not check running nodes in Docker.' };
  }
  const veto = running.find((config) => config.get('dashmate.autoUpdate.mode') === 'off');
  const counted = running.filter((config) => isEnrolled(config) && (config.get('dashmate.autoUpdate.mode') !== 'on-lock-in'
    || driveSettings(config, project(config)).lockInApplies));
  const mode = getEffectiveMode(counted);
  const rows = await Promise.all(counted.map(async (config) => {
    const name = config.getName();
    const row = {
      config: name,
      mode: config.get('dashmate.autoUpdate.mode'),
      ...driveSettings(config, project(config)),
      driveImage: null,
      lockIn: null,
    };
    if (!row.lockInApplies || !docker) { return row; }
    const budgetMs = deadline ? Math.max(0, Math.min(90000, deadline - Date.now() - 15000)) : 90000;
    const result = await probe({ ...row, docker, signal, inspectOnly, budgetMs });
    Object.assign(row, result);
    if (inspectOnly) { return row; }
    const prior = saved?.[name];
    if (row.lockIn) {
      row.observedAt = Date.now();
    } else if (sameDrive(row, prior) && validObservation(prior) && Number.isSafeInteger(prior.observedAt)) {
      row.lockIn = { latest: prior.latest, nextEpoch: prior.nextEpoch };
      row.observedAt = prior.observedAt;
    }
    return row;
  }));
  return {
    mode,
    rows,
    packageMode: veto ? 'off' : mode,
    ...(veto && { veto: true, blocker: project(veto), message: 'A running mainnet or testnet config has auto-update off.' }),
  };
}

export function joinObservations(rows, previous) {
  return chainObservations(rows.map((row) => {
    const prior = previous.find((entry) => sameDrive(row, entry));
    return { ...row, lockIn: prior?.lockIn ?? null };
  }));
}

export async function applyDecision(config, project, entry, docker, signal, version, {
  lock = loadImageLock().lock, dashmateVersion = DASHMATE_VERSION,
} = {}) {
  const mode = config.get('dashmate.autoUpdate.mode');
  const settings = driveSettings(config, project);
  let own;
  let identityChanged = false;
  if (settings.lockInApplies && validObservation(entry?.lockIn)) {
    const current = await probeLockIn({ ...settings, docker, signal, inspectOnly: true });
    if (sameDrive({ ...settings, ...current }, entry)) { own = entry; }
    identityChanged = current.reason === 'other-chain' || Boolean(current.driveImage && !own);
  }
  const running = own?.lockIn.latest;
  const nextEpoch = own?.chainNextEpoch;
  const allowed = isEnrolled(config) && isStepAllowed(mode, {
    from: version,
    to: dashmateVersion,
    running,
    fromProtocol: running,
    toProtocol: lock.protocolVersion,
    nextEpoch,
    unattended: lock.unattended,
  });
  const recovering = allowed && running < nextEpoch && running < lock.protocolVersion
    ? ['drive_abci', 'drive_tenderdash'] : [];
  let outcome;
  if (version === dashmateVersion && running < nextEpoch && lock.protocolVersion >= nextEpoch) {
    outcome = 'drive-outdated';
  } else if (version !== dashmateVersion && lock.unattended === false) {
    outcome = 'manual-only';
  } else if (mode === 'on-lock-in' && !settings.lockInApplies) {
    outcome = 'inactive';
  } else if (settings.lockInApplies && !own && mode !== 'off') {
    outcome = 'lock-in-unknown';
  } else if (mode === 'on-lock-in' && running >= nextEpoch) {
    outcome = 'not-locked-in';
  }
  return { allowed, recovering, own, outcome, identityChanged };
}

export async function dockerDaemon(docker, signal) {
  const info = await withAbort(signal, () => docker.info({ abortSignal: signal }));
  if (typeof info.ID !== 'string' || !info.ID) { throw new Error('Docker daemon ID is unavailable.'); }
  return info.ID;
}

export async function sameDaemon(docker, environment, signal) {
  try {
    return await dockerDaemon(docker, signal) === environment.DASHMATE_AUTO_UPDATE_DAEMON;
  } catch {
    signal?.throwIfAborted();
    return false;
  }
}

export function combineHomePlans(plans, allowSharedPackage = false, inventory = undefined) {
  const rows = chainObservations(plans.flatMap((plan) => plan.rows ?? []));
  const veto = plans.find((plan) => plan.veto);
  if (veto) {
    return { rows, mode: 'off', blocker: veto.blocker, message: 'A running Dashmate home vetoed the shared package upgrade.' };
  }
  const known = new Set(plans.flatMap(({ projects }) => projects));
  const unknown = (inventory ?? plans.flatMap((plan) => plan.foreign)).find((project) => !known.has(project));
  if (unknown && !allowSharedPackage) {
    return { rows, mode: 'off', blocker: unknown, message: `${unknown} runs from a home this host cannot check.` };
  }
  const mode = AUTO_UPDATE_MODES.slice(1).find((option) => plans.some((plan) => plan.mode === option));
  return { rows, mode: mode ?? 'off' };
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

export async function applyUpdates(configs, {
  listContainers, docker, runApply, observations = {}, project = (config) => config.getName(),
  lock, verifyRecovered = async () => false,
  stateFile, packageResult, dryRun, deadline, now = Date.now, signal,
  dashmateVersion = DASHMATE_VERSION,
}) {
  signal?.throwIfAborted();
  const status = {
    lastTickAt: new Date().toISOString(),
    mode: 'off',
    outcome: packageResult.outcome,
    installedVersion: dashmateVersion,
    newerOutsidePolicy: packageResult.newerOutsidePolicy ?? null,
    package: packageResult,
    configs: Object.create(null),
    lockIn: Object.create(null),
  };
  const previous = readState(stateFile);
  const previousConfigs = previous.configs ?? {};
  const isRecovering = (name) => Object.hasOwn(previousConfigs, name)
    && previousConfigs[name].outcome === INTERRUPTED_RESTART;
  const eligible = configs.filter((config) => isRecovering(config.getName()) || isEnrolled(config));
  // A deadline or failed Docker call gives no evidence that a node changed.
  // Retain its own answer for the next plan, which must recheck the image.
  for (const config of eligible) {
    const name = config.getName();
    const saved = previous.lockIn?.[name];
    if (!validObservation(saved) || !Number.isSafeInteger(saved.observedAt)) { continue; }
    const settings = driveSettings(config, project(config));
    const entry = observations[name];
    const driveImage = entry?.driveImage ?? saved.driveImage;
    if (settings.lockInApplies && entry?.reason !== 'other-chain' && sameDrive({ ...settings, driveImage }, saved)) {
      status.lockIn[name] = saved;
    }
  }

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
    let chainNextEpoch;
    let containers;
    const budget = preStopBudget(dryRun ? undefined : deadline, signal, now);
    try {
      containers = await withAbort(budget.signal, () => listContainers(config, budget.signal));
      const { core, version } = await inspectRunningVersion(containers, docker, budget.signal);
      const target = marker && (parseVersion(marker.targetVersion) ?? dashmateVersion);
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
        if (!containers.length && !marker && config.getStored && config.getStored('dashmate.autoUpdate.mode') === null) {
          continue;
        }
        const entry = observations[name];
        const decision = await applyDecision(config, project(config), entry, docker, budget.signal, version, {
          lock, dashmateVersion,
        });
        if (decision.own) {
          const { network, chainId, driveImage, observedAt, lockIn } = decision.own;
          status.lockIn[name] = { project: project(config), network, chainId, driveImage, observedAt, ...lockIn };
          chainNextEpoch = decision.own.chainNextEpoch;
        } else if (decision.identityChanged) {
          delete status.lockIn[name];
        }
        if (!core) {
          apply = { outcome: 'not-running' };
        } else if (!version) {
          apply = { outcome: 'unknown', message: 'Could not read the running Dashmate helper version.' };
        } else if (decision.allowed) {
          budget.signal?.throwIfAborted();
          apply = dryRun ? { outcome: 'apply-available' } : await runApply(name, deadline);
          if (apply.outcome === 'deferred') {
            deferred.push(name);
          }
        } else if (decision.outcome) {
          apply = { outcome: decision.outcome, reason: observations[name]?.reason };
        } else {
          apply = { outcome: semver.eq(version, dashmateVersion) ? 'up-to-date' : 'outside-policy' };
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
    if (chainNextEpoch) { apply.chainNextEpoch = chainNextEpoch; }
    status.configs[name] = apply;
  }

  status.mode = getEffectiveMode(eligible.filter((config) => Object.hasOwn(status.configs, config.getName())));
  if (status.outcome === 'off' && status.mode !== 'off') {
    status.outcome = 'package-skipped';
  }
  const first = ordered[0]?.getName();
  status.nextConfig = deferred.find((name) => name !== first) ?? deferred[0] ?? null;
  const outcomes = Object.values(status.configs).map(({ outcome }) => outcome);
  if (outcomes.includes('failed') || status.outcome === 'failed') {
    status.outcome = 'failed';
  } else if (outcomes.includes(INTERRUPTED_RESTART)) {
    status.outcome = INTERRUPTED_RESTART;
  } else if (outcomes.includes('drive-outdated')) {
    status.outcome = 'drive-outdated';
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
