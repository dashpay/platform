import { Listr } from 'listr2';
import lockfile from 'proper-lockfile';
import { DASHMATE_HELPER_DOCKER_IMAGE, NETWORK_LOCAL, OUTPUT_FORMATS } from '../constants.js';

/**
 * Read the node and its helper from the same Compose listing.
 *
 * @param {Config} config
 * @param {Docker} docker
 * @param {DockerCompose} dockerCompose
 * @param {string[]} services
 * @return {Promise<Object|null>} The reason to skip a restart, or null if needed
 */
async function probeNode(config, docker, dockerCompose, services) {
  const containers = await dockerCompose.getContainersList(config);
  const running = containers.filter(({ State: state }) => state === 'running');
  if (!running.some(({ Service: service }) => services.includes(service))) {
    return { state: 'not-running', message: 'The node is stopped. Run dashmate start to start it.' };
  }

  const helper = running.find(({ Service: service }) => service === 'dashmate_helper');
  let image = helper?.Image;
  if (helper && !image) {
    // Early versions of Compose V2 omit Image from ps output.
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
 * Read whether the selected config needs to apply the installed build.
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

  const status = await probeNode(config, docker, dockerCompose, serviceList.map(({ name }) => name));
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
  docker, dockerCompose, getServiceList, homeDir, assertPlatformCanStart, restartNodeTask, flags,
}) {
  const serviceList = config.get('network') === NETWORK_LOCAL ? [] : getServiceList(config);
  const status = await probeUpdatedNode(config, docker, dockerCompose, serviceList);
  if (status) {
    return status;
  }

  const services = serviceList.map(({ name }) => name);
  await assertPlatformCanStart(config);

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
    const guardedStatus = await probeNode(config, docker, dockerCompose, services);
    if (compromised) {
      throw new Error(lockLost);
    }
    if (guardedStatus) {
      return guardedStatus;
    }

    const isVerbose = flags.verbose;
    const tasks = new Listr(
      [{
        title: `Restarting ${config.getName()} node`,
        task: () => restartNodeTask(config),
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

    const verified = await probeNode(config, docker, dockerCompose, services);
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
