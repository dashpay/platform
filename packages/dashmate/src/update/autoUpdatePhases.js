import semver from 'semver';
import {
  DASHMATE_VERSION, NETWORK_LOCAL, NETWORK_MAINNET, NETWORK_TESTNET,
} from '../constants.js';
import { parseVersion } from '../util/remoteInput.js';
import { AUTO_UPDATE_MODES, isUpdateWithinPolicy } from './autoUpdatePolicy.js';
import {
  checkSoak, INTERRUPTED_RESTART, readState, RECOVERY_MESSAGE, writeState,
} from './autoUpdateState.js';
import { INSTALL_METHODS } from './detectInstallMethod.js';
import { CANDIDATE_STATE } from './resolveUpdateCandidate.js';

export function isEnrolled(config) {
  return config.get('network') !== NETWORK_LOCAL
    && AUTO_UPDATE_MODES.slice(1).includes(config.get('dashmate.autoUpdate.mode'));
}

function getEffectiveMode(configs) {
  const enrolled = configs.filter(isEnrolled).map((config) => config.get('dashmate.autoUpdate.mode'));
  return AUTO_UPDATE_MODES.find((option) => enrolled.includes(option)) ?? 'off';
}

export async function planUpdate(configs, listContainers) {
  const mode = getEffectiveMode(configs);
  if (mode === 'off') {
    return { mode, packageMode: mode };
  }

  const optOuts = configs.filter((config) => [NETWORK_MAINNET, NETWORK_TESTNET].includes(config.get('network'))
    && config.get('dashmate.autoUpdate.mode') === 'off');

  try {
    const running = await Promise.all(optOuts.map((config) => listContainers(config)));
    if (running.some((containers) => containers.length > 0)) {
      return { mode, packageMode: 'off', message: 'A running mainnet or testnet config has auto-update off.' };
    }
  } catch {
    return { mode, packageMode: 'off', message: 'Could not check opted-out nodes in Docker.' };
  }

  return { mode, packageMode: mode };
}

export function listRunningContainers(config, docker, generateEnvs) {
  const { COMPOSE_PROJECT_NAME: project } = generateEnvs(config);
  return docker.listContainers({
    filters: { label: [`com.docker.compose.project=${project}`], status: ['running'] },
  }).then((containers) => containers.filter(({ Labels }) => (
    Labels?.['com.docker.compose.oneoff']?.toLowerCase() !== 'true'
  )));
}

export async function inspectRunningVersion(containers, docker) {
  const service = (container) => container.Labels?.['com.docker.compose.service'];
  const core = containers.some((container) => service(container) === 'core');
  const helpers = containers.filter((container) => service(container) === 'dashmate_helper');
  if (!core || helpers.length !== 1) {
    return { core, version: null };
  }

  const [helper] = helpers;
  const readTag = (image) => parseVersion(/^(?:docker\.io\/)?dashpay\/dashmate-helper:(.+)$/.exec(image)?.[1]);
  const version = readTag(helper.Image);
  if (version || !docker || !helper.Id) {
    return { core, version };
  }

  // Docker may list an image ID or digest after its tag has been moved.
  const inspected = await docker.getContainer(helper.Id).inspect();
  return { core, version: readTag(inspected.Config?.Image) };
}

export async function updatePackage({
  updater, installMethod, mode, seenFile, dryRun = false,
}) {
  const deb = installMethod.method === INSTALL_METHODS.DEB;
  let candidate;
  try {
    const rootAccess = deb && !dryRun ? await updater.ensureRootAccess() : null;
    if (deb && !dryRun) {
      const refresh = await updater.refreshAptLists({ rootAccess });
      if (refresh.state !== 'refreshed') {
        return { outcome: 'unknown', message: refresh.message };
      }
    }

    candidate = await updater.resolveUpdateCandidate({ installMethod, policy: mode });
    const newerOutsidePolicy = candidate.details?.newerOutsidePolicy ?? null;
    if (candidate.state !== CANDIDATE_STATE.UPDATE_AVAILABLE) {
      return { outcome: candidate.state, message: candidate.message, newerOutsidePolicy };
    }

    if (!checkSoak(seenFile, candidate, { dryRun, nested: !deb })) {
      return { outcome: 'soaking', message: `Soaking Dashmate ${candidate.installableVersion} for six hours.`, newerOutsidePolicy };
    }

    if (dryRun) {
      return { outcome: 'update-available', message: candidate.message, newerOutsidePolicy };
    }

    await updater.upgradePackage({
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
    return {
      outcome: 'unknown',
      message: error.message,
      newerOutsidePolicy: candidate?.details?.newerOutsidePolicy ?? null,
    };
  }
}

export async function applyUpdates(configs, {
  listContainers, docker, runApply, stateFile, packageResult, dryRun,
}) {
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
  for (const config of configs) {
    const name = config.getName();
    const recovery = Object.hasOwn(previous.configs ?? {}, name)
      && previous.configs[name].outcome === INTERRUPTED_RESTART;
    if (!recovery && !isEnrolled(config)) {
      continue;
    }

    let apply;
    try {
      // Each iteration observes the running containers immediately before launching apply.
      const containers = await listContainers(config);
      const { core, version } = await inspectRunningVersion(containers, docker);
      if (recovery && !(core && version && semver.eq(version, DASHMATE_VERSION))) {
        apply = { outcome: INTERRUPTED_RESTART, message: RECOVERY_MESSAGE };
      } else if (!core) {
        apply = { outcome: 'not-running' };
      } else if (!version) {
        apply = { outcome: 'unknown', message: 'Could not read the running Dashmate helper version.' };
      } else if (isEnrolled(config)
        && isUpdateWithinPolicy(version, DASHMATE_VERSION, config.get('dashmate.autoUpdate.mode'))) {
        apply = dryRun ? { outcome: 'apply-available' } : await runApply(name);
      } else {
        apply = { outcome: semver.eq(version, DASHMATE_VERSION) ? 'up-to-date' : 'outside-policy' };
      }
    } catch (error) {
      apply = recovery
        ? { outcome: INTERRUPTED_RESTART, message: RECOVERY_MESSAGE }
        : { outcome: 'failed', message: error.message };
    }

    // A child records this before sending the stop request, so a killed tick
    // leaves the recovery instruction on disk even if the parent never returns.
    if (!dryRun && apply.outcome === 'failed' && !apply.restarted) {
      const { configs: journal } = readState(stateFile);
      if (journal && Object.hasOwn(journal, name) && journal[name].outcome === INTERRUPTED_RESTART) {
        apply = { outcome: INTERRUPTED_RESTART, message: RECOVERY_MESSAGE };
      }
    }
    status.configs[name] = apply;
  }

  const outcomes = Object.values(status.configs).map(({ outcome }) => outcome);
  if (outcomes.includes(INTERRUPTED_RESTART)) {
    status.outcome = INTERRUPTED_RESTART;
  } else if (outcomes.includes('failed')) {
    status.outcome = 'failed';
  } else if (status.outcome !== 'unknown' && outcomes.includes('deferred')) {
    status.outcome = 'deferred';
  } else if (status.outcome !== 'unknown' && outcomes.includes('restarted')) {
    status.outcome = 'applied';
  }

  if (!dryRun) {
    writeState(stateFile, { ...readState(stateFile), ...status });
  }
  return status;
}
