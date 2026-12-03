import { Listr } from 'listr2';
import lockfile from 'proper-lockfile';
import { DASHMATE_HELPER_DOCKER_IMAGE, NETWORK_LOCAL, OUTPUT_FORMATS } from '../constants.js';

const PLATFORM_SERVICES = ['drive_abci', 'drive_tenderdash', 'rs_dapi', 'gateway'];
const GATEWAY_RATE_LIMITER_SERVICES = ['gateway_rate_limiter', 'gateway_rate_limiter_redis'];
const IMAGE_ID = /^(?:sha256:)?[a-f0-9]{12,64}$/i;
const CORE_RPC_TIMEOUT_MS = 5000;

/**
 * Read the node and its helper from the same Compose listing.
 *
 * @param {Config} config
 * @param {Docker} docker
 * @param {DockerCompose} dockerCompose
 * @param {string[]} requiredServices
 * @return {Promise<Object|null>} The reason to skip a restart, or null if needed
 */
async function probeNode(config, docker, dockerCompose, requiredServices) {
  const containers = await dockerCompose.getContainersList(config);
  const running = containers.filter(({ State: state }) => state === 'running');
  if (running.length === 0) {
    return { state: 'not-running', message: 'The node is stopped. Run dashmate start to start it.' };
  }

  const runningServices = new Set(running.map(({ Service: service }) => service));
  const missing = requiredServices.filter((service) => !runningServices.has(service));
  if (missing.length > 0) {
    throw new Error(`The node is only partially running. Required services down: ${missing.join(', ')}.`);
  }

  const helper = running.find(({ Service: service }) => service === 'dashmate_helper');
  let image = helper?.Image;
  if (helper && (!image || IMAGE_ID.test(image))) {
    // Compose can omit the image or show an ID when a tag has moved.
    const { Config: { Image: configuredImage } } = await docker.getContainer(helper.ID).inspect();
    image = configuredImage;
  }

  if (image === 'dashmate-helper:local') {
    return { state: 'skipped', message: 'The running helper is built locally. Skipping the restart.' };
  }
  if (image === DASHMATE_HELPER_DOCKER_IMAGE) {
    return { state: 'up-to-date', message: 'The running helper already matches this dashmate version.' };
  }

  return null;
}

/**
 * Confirm Core can be stopped without a masternode DKG wait.
 *
 * @param {Config} config
 * @param {createRpcClient} createRpcClient
 * @param {getConnectionHost} getConnectionHost
 * @return {Promise<void>}
 */
async function assertLiveCoreIsFullnode(config, createRpcClient, getConnectionHost) {
  try {
    const rpc = createRpcClient({
      host: await getConnectionHost(config, 'core', 'core.rpc.host'),
      port: config.get('core.rpc.port'),
      user: 'dashmate',
      pass: config.get('core.rpc.users.dashmate.password'),
      timeout: CORE_RPC_TIMEOUT_MS,
    });
    await rpc.callWithParams('masternode', ['status']);
  } catch (e) {
    // Core sends this exact internal error when its active masternode context
    // is absent. Other internal errors do not establish the running mode.
    if (e.code === -32603 && e.message === 'This node does not run an active masternode.') {
      return;
    }
    throw new Error('Could not confirm the running Core masternode mode. The node was left running.', { cause: e });
  }

  throw new Error('Core is running in masternode mode but the saved config has it disabled. The node was left running.');
}

function getRequiredServices(config, serviceList) {
  const requiredServices = ['core'];
  if (config.get('platform.enable')) {
    requiredServices.push(...PLATFORM_SERVICES);
    requiredServices.push(...GATEWAY_RATE_LIMITER_SERVICES.filter(
      (name) => serviceList.some((service) => service.name === name),
    ));
  }
  if (config.get('platform.quorumList.enabled')) {
    requiredServices.push('quorum_list');
  }
  return requiredServices;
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
export async function probeUpdatedNode(config, docker, dockerCompose, serviceList) {
  if (config.get('network') === NETWORK_LOCAL) {
    return {
      state: 'skipped',
      message: 'Local network. Follow Local Network Updates in the Dashmate update guide (docs/update.md).',
    };
  }

  const status = await probeNode(config, docker, dockerCompose, getRequiredServices(config, serviceList));
  if (!status && serviceList.some(({ name, isBuiltLocally }) => name === 'dashmate_helper' && isBuiltLocally)) {
    return { state: 'skipped', message: 'This config builds its helper locally. Skipping the restart.' };
  }
  return status;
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
  checkConfigBeforeStop, createRpcClient, getConnectionHost, restartNodeTask, flags,
}) {
  if (config.get('network') === NETWORK_LOCAL) {
    return {
      state: 'skipped',
      message: 'Local network. Follow Local Network Updates in the Dashmate update guide (docs/update.md).',
    };
  }

  const serviceList = getServiceList(config);
  const requiredServices = getRequiredServices(config, serviceList);
  const status = await probeNode(config, docker, dockerCompose, requiredServices);
  if (status) {
    return status;
  }
  if (serviceList.some(({ name, isBuiltLocally }) => name === 'dashmate_helper' && isBuiltLocally)) {
    return { state: 'skipped', message: 'This config builds its helper locally. Skipping the restart.' };
  }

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

  const lockLost = 'Lost the dashmate update restart guard.';
  try {
    // Another update may have finished between the probe and acquisition.
    const guardedStatus = await probeNode(config, docker, dockerCompose, requiredServices);
    if (compromised) {
      throw new Error(lockLost);
    }
    if (guardedStatus) {
      return guardedStatus;
    }
    if (config.get('core.masternode.enable') === false) {
      await assertLiveCoreIsFullnode(config, createRpcClient, getConnectionHost);
    }

    const isVerbose = flags.verbose;
    const tasks = new Listr(
      [{
        title: `Restarting ${config.getName()} node`,
        task: () => restartNodeTask(config, {
          beforeStop: () => {
            if (compromised) {
              throw new Error(lockLost);
            }
            checkConfigBeforeStop();
            assertGatewayCanStart();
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
      isVerbose,
      isSafe: true,
      isForce: undefined,
      platformOnly: false,
    });

    const verified = await probeNode(config, docker, dockerCompose, requiredServices);
    if (verified?.state !== 'up-to-date') {
      throw new Error(`The helper is not running ${DASHMATE_HELPER_DOCKER_IMAGE} after the restart. Check dashmate status.`);
    }
    if (compromised) {
      throw new Error(lockLost);
    }

    return { state: 'restarted', message: null };
  } finally {
    if (!compromised) {
      await release();
    }
  }
}
