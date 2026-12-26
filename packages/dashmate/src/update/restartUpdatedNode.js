import { Listr } from 'listr2';
import lockfile from 'proper-lockfile';
import {
  pinnedImage, samePinnedImage, runningImageId, recordedImageId, installedHelperRef, platformImageId,
} from './pinnedImage.js';
import inspectDockerImage from '../docker/inspectDockerImage.js';
import isOneOffContainer from '../docker/isOneOffContainer.js';
import withAbort from '../util/withAbort.js';
import { DASHMATE_HELPER_DOCKER_IMAGE, NETWORK_LOCAL, OUTPUT_FORMATS } from '../constants.js';
import DockerComposeError from '../docker/errors/DockerComposeError.js';

const IMAGE_ID = /^(?:sha256:)?[a-f0-9]{12,64}$/i;
const CORE_FULLNODE_REPLY = 'error code: -32603\nerror message:\nThis node does not run an active masternode.';
// dash-cli returns the absolute RPC error code, truncated to one byte by Linux.
const CORE_FULLNODE_EXIT = 32603 % 256;

// Docker can omit the trailing slash. Keep every path component as reported.
function withoutTrailingSlash(directory) {
  return directory.length > 1 && directory.endsWith('/') ? directory.slice(0, -1) : directory;
}

export function assertRunningReplicas(running, expected) {
  const counts = new Map();
  for (const { Service: service } of running) {
    counts.set(service, (counts.get(service) ?? 0) + 1);
  }
  const missing = Object.entries(expected)
    .filter(([name, replicas]) => (counts.get(name) ?? 0) < replicas)
    .map(([name, replicas]) => `${name} (${counts.get(name) ?? 0}/${replicas})`);
  if (missing.length > 0) {
    throw new Error(`The node is only partially running. Required service replicas missing: ${missing.join(', ')}.`);
  }
}

function checkBeforeRestart({ containers, running }, expected, recovering) {
  if (recovering.length) {
    assertRunningReplicas(running, { core: 1, dashmate_helper: 1 });
    for (const service of recovering) {
      const instances = containers.filter(({ Service }) => Service === service);
      if (!expected[service] || instances.length !== expected[service]
        || instances.some(({ State }) => !['running', 'restarting'].includes(State))) {
        throw new Error(`The node is only partially running. Cannot recover ${service}.`);
      }
    }
  }
  const stopped = new Set(
    containers
      .filter(({ State: state }) => state !== 'running')
      .map(({ Service: service }) => service),
  );
  assertRunningReplicas(running, Object.fromEntries(
    Object.entries(expected).filter(([name]) => stopped.has(name) && !recovering.includes(name)),
  ));
}

/**
 * Read the node and its helper from the same Compose listing.
 *
 * @param {Config} config
 * @param {Docker} docker
 * @param {DockerCompose} dockerCompose
 * @return {Promise<Object>} Containers, running containers, and the reason to skip, if any
 */
async function probeNode(config, docker, dockerCompose, expectedImage, signal) {
  const pins = dockerCompose.imageState?.(config)?.pins;
  const helperImage = installedHelperRef(pins?.dashmate_helper, expectedImage);
  const options = signal ? { all: true, signal } : { all: true };
  const containers = (await withAbort(signal, () => dockerCompose.getContainersList(config, options)))
    .filter((container) => !isOneOffContainer(container));
  const running = containers.filter(({ State: state }) => state === 'running');
  if (running.length === 0) {
    return {
      containers,
      running,
      status: { state: 'not-running', message: 'The node is stopped. Run dashmate start to start it.' },
    };
  }

  // Only Core is needed to classify the old node as running. Previously
  // deployed stopped services are checked separately from newly enabled ones.
  assertRunningReplicas(running, { core: 1 });

  const helper = running.find(({ Service: service }) => service === 'dashmate_helper');
  if (!helper) {
    return { containers, running, status: null };
  }

  const { Image: image } = helper;
  const inspectOptions = signal ? [{ abortSignal: signal }] : [];
  const bothPinned = pinnedImage(image) && pinnedImage(helperImage);
  const inspectId = !image || IMAGE_ID.test(image)
    || (!bothPinned && (pinnedImage(image) || pinnedImage(helperImage)));
  const inspected = inspectId
    ? await withAbort(signal, () => docker.getContainer(helper.ID).inspect(...inspectOptions))
    : null;
  if ((inspected?.Config.Image ?? image) === 'dashmate-helper:local') {
    return {
      containers,
      running,
      status: { state: 'skipped', message: 'The running helper is built locally. Skipping the restart.' },
    };
  }

  // A tag name recorded at container creation can now point to a different
  // image. When Compose omits the name or shows an ID, compare image content.
  let current = image === helperImage || samePinnedImage(image, helperImage);
  if (inspected) {
    const held = pins?.dashmate_helper;
    const expectedId = (held?.displayRef === helperImage && recordedImageId(held))
      || platformImageId(await inspectDockerImage(docker, helperImage, { signal }), pinnedImage(helperImage)?.digest);
    if (!inspected.Image || !expectedId) {
      throw new Error('Docker did not report the Dashmate helper image IDs.');
    }
    current = runningImageId(inspected, expectedId) === expectedId;
  }
  if (current && pins) {
    const replicas = await dockerCompose.getServiceReplicas(config, { signal });
    for (const [name, count] of Object.entries(replicas)) {
      if (!count) { continue; }
      const target = recordedImageId(pins[name]);
      const instances = running.filter((container) => container.Service === name);
      if (!target || instances.length < count) { current = false; break; }
      for (const container of instances) {
        const metadata = await withAbort(signal, () => docker.getContainer(container.ID).inspect(...inspectOptions));
        if (runningImageId(metadata, target) !== target) { current = false; break; }
      }
    }
  }
  if (current) {
    return {
      containers,
      running,
      status: { state: 'up-to-date', message: 'The running images match the prepared release.' },
    };
  }

  return { containers, running, status: null };
}

/**
 * Confirm Core can be stopped without a masternode DKG wait.
 *
 * @param {Config} config
 * @param {DockerCompose} dockerCompose
 * @return {Promise<void>}
 */
async function assertLiveCoreIsFullnode(config, dockerCompose, signal) {
  try {
    // Use Core's in-container cookie and loopback. If the mounted config's
    // RPC port changed since start, an inconclusive probe must refuse restart.
    await dockerCompose.execCommand(config, 'core', [
      'dash-cli', '-datadir=/home/dash/.dashcore', '-rpcconnect=127.0.0.1', '-rpcclienttimeout=5',
      'masternode', 'status',
    ], ...(signal ? [[], signal] : []));
  } catch (e) {
    signal?.throwIfAborted();
    const result = e instanceof DockerComposeError ? e.getDockerComposeResult() : null;
    if (result?.exitCode === CORE_FULLNODE_EXIT && result.err?.trim() === CORE_FULLNODE_REPLY) {
      return;
    }
    throw new Error('Could not confirm the running Core masternode mode. The node was left running.', { cause: e });
  }

  throw new Error('Core is running in masternode mode but the saved config has it disabled. The node was left running.');
}

/**
 * Check whether a running node needs to apply the installed release.
 *
 * @param {Config} config
 * @param {Docker} docker
 * @param {DockerCompose} dockerCompose
 * @param {Object[]} serviceList
 * @return {Promise<Object|null>}
 */
export async function probeUpdatedNode(
  config,
  docker,
  dockerCompose,
  serviceList,
  expectedImage = DASHMATE_HELPER_DOCKER_IMAGE,
) {
  if (config.get('network') === NETWORK_LOCAL) {
    return {
      state: 'skipped',
      message: 'Local network. Follow Local Network Updates in the Dashmate update guide (docs/update.md).',
    };
  }

  const initial = await probeNode(config, docker, dockerCompose, expectedImage);
  if (initial.status) {
    if (initial.status.state === 'up-to-date') {
      const expected = await dockerCompose.getServiceReplicas(config);
      assertRunningReplicas(initial.running, expected);
    }
    return initial.status;
  }
  if (serviceList.some(({ name, isBuiltLocally }) => name === 'dashmate_helper' && isBuiltLocally)) {
    return { state: 'skipped', message: 'This config builds its helper locally. Skipping the restart.' };
  }
  return null;
}

/**
 * Apply a Dashmate version after the images and service files are ready.
 *
 * @param {Config} config
 * @param {Object} dependencies
 * @return {Promise<Object>}
 */
export default async function restartUpdatedNode(config, {
  docker, dockerCompose, getServiceList, homeDir, assertPlatformCanStart, assertGatewayCanStart,
  checkConfigBeforeStop, restartNodeTask, flags, dkgTimeoutMs, dkgSignal, onBeforeStop, recovering = [],
  expectedImage = DASHMATE_HELPER_DOCKER_IMAGE,
}) {
  if (config.get('network') === NETWORK_LOCAL) {
    return {
      state: 'skipped',
      message: 'Local network. Follow Local Network Updates in the Dashmate update guide (docs/update.md).',
    };
  }

  const initial = await probeNode(config, docker, dockerCompose, expectedImage, dkgSignal);
  if (initial.status && initial.status.state !== 'up-to-date') {
    return initial.status;
  }
  const replicaOptions = dkgSignal ? [{ signal: dkgSignal }] : [];
  const expected = await withAbort(dkgSignal, () => dockerCompose.getServiceReplicas(config, ...replicaOptions));
  if (initial.status) {
    assertRunningReplicas(initial.running, expected);
    return initial.status;
  }
  if (getServiceList(config).some(({ name, isBuiltLocally }) => name === 'dashmate_helper' && isBuiltLocally)) {
    return { state: 'skipped', message: 'This config builds its helper locally. Skipping the restart.' };
  }
  if (!(expected.core > 0 && expected.dashmate_helper > 0)) {
    throw new Error('The target Compose config must start Core and the Dashmate helper before it can be applied.');
  }
  checkBeforeRestart(initial, expected, recovering);

  await assertPlatformCanStart(config);
  assertGatewayCanStart();

  const guardPath = homeDir.joinPath('.update-restart.lock');
  let compromised = false;
  let release;
  try {
    release = await lockfile.lock(guardPath, {
      lockfilePath: guardPath,
      realpath: false,
      retries: 0,
      stale: 60000,
      onCompromised: () => {
        compromised = true;
      },
    });
  } catch (e) {
    if (e.code === 'ELOCKED') {
      throw new Error('another dashmate update is restarting a node');
    }
    throw e;
  }

  let releasePins;
  const unconfirmedHome = new Error('The running node does not show that it was started from this home, and another home does not answer. The node was left running.');
  const lockLost = 'Lost the dashmate update restart guard.';
  try {
    // Another update may have finished between the probe and acquisition.
    const guarded = await probeNode(config, docker, dockerCompose, expectedImage, dkgSignal);
    if (compromised) {
      throw new Error(lockLost);
    }
    if (guarded.status) {
      if (guarded.status.state === 'up-to-date') {
        assertRunningReplicas(guarded.running, expected);
      }
      return guarded.status;
    }
    checkBeforeRestart(guarded, expected, recovering);
    if (config.get('core.masternode.enable') === false) {
      await withAbort(dkgSignal, () => assertLiveCoreIsFullnode(config, dockerCompose, dkgSignal));
    }

    const imagePins = new Map();
    const isVerbose = flags.verbose;
    const tasks = new Listr(
      [{
        title: `Restarting ${config.getName()} node`,
        task: () => restartNodeTask(config, {
          ...(flags['auto-update'] ? { noFollow: true } : {}),
          skipPullMissingImages: true,
          beforeStop: async (boundary) => {
            if (compromised) {
              throw new Error(lockLost);
            }
            checkConfigBeforeStop();
            if (dockerCompose.prepareImages) {
              releasePins ??= await dockerCompose.lockImageState(config);
              const { pins } = await dockerCompose.prepareImages(config, {
                discover: 'apply', localOnly: true, lockHeld: true, signal: dkgSignal,
              });
              imagePins.set(config.getName(), pins);
            }
            assertGatewayCanStart({ beforeStop: true });
            // A copied home can name the same project. Check again after the DKG wait,
            // before recording a restart or stopping any container.
            if (flags['auto-update'] && process.env.DASHMATE_AUTO_UPDATE_SILENT_HOME === '1') {
              const containers = await dockerCompose.getContainersList(config, { signal: dkgSignal }).catch(() => {
                dkgSignal?.throwIfAborted();
                return [];
              });
              const helpers = containers.filter((item) => item.Service === 'dashmate_helper'
                && item.State === 'running' && !isOneOffContainer(item));
              const home = withoutTrailingSlash(homeDir.getPath());
              if (helpers.length !== 1 || !helpers[0].Mounts?.some(({ Source }) => (
                typeof Source === 'string' && withoutTrailingSlash(Source) === home
              ))) {
                throw unconfirmedHome;
              }
            }
            onBeforeStop?.(boundary, expected);
          },
        }),
      }],
      {
        renderer: (flags.format === OUTPUT_FORMATS.JSON && 'silent')
          || (isVerbose && 'verbose')
          || 'default',
        rendererOptions: {
          showTimer: isVerbose,
          clearOutput: false,
          collapse: false,
          showSubtasks: true,
        },
      },
    );

    await tasks.run({
      imagePins,
      isVerbose,
      isSafe: true,
      ...(dkgTimeoutMs === undefined ? {} : { dkgTimeoutMs, dkgSignal }),
      isForce: undefined,
      platformOnly: false,
    });

    const verified = await probeNode(config, docker, dockerCompose, expectedImage);
    if (verified.status?.state !== 'up-to-date') {
      throw new Error(`Some required containers are missing or running a different image after restart. Run dashmate status and dashmate restart.`);
    }
    assertRunningReplicas(verified.running, expected);
    if (compromised) {
      throw new Error(lockLost);
    }

    return { state: 'restarted', message: null };
  } catch (error) {
    if (error === unconfirmedHome) { return { state: 'skipped', message: error.message }; }
    throw error;
  } finally {
    await releasePins?.();
    if (!compromised) {
      await release();
    }
  }
}
