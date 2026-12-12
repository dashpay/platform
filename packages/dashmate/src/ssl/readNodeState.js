/**
 * Where a node stands, as far as getting its gateway serving again goes.
 *
 * Each state is the one a different command recovers from, and the start and
 * stop tasks refuse every other: `start` while anything runs, `start
 * --platform` while any Platform service runs, `restart --platform` while none
 * does - and both Platform commands without Core.
 */
export const NODE_STATE = {
  /** The gateway is running. */
  RUNNING: 'running',
  /** Nothing of the node is running. */
  STOPPED: 'stopped',
  /** Core runs and no Platform service does. */
  PLATFORM_STOPPED: 'platform-stopped',
  /** Core and another Platform service run, and the gateway does not. */
  GATEWAY_STOPPED: 'gateway-stopped',
};

/**
 * Read the node's state from Compose, or null when it cannot be established.
 *
 * Every read goes through isNodeRunning, which lists the project's containers
 * and picks the services out itself: asking Compose about one service by name
 * fails on Compose before 2.15 when that service has no container. Platform is
 * judged by the same profiles the stop task checks before `restart --platform`.
 *
 * A mix no single command recovers from - Core down while something else runs -
 * is reported as null, like a Docker that cannot be asked, so nothing is said
 * about it rather than a command that refuses.
 *
 * @param {Config} config
 * @param {Object} dependencies
 * @param {DockerCompose} dependencies.dockerCompose
 * @param {getConfigProfiles} dependencies.getConfigProfiles
 * @param {AbortSignal} [dependencies.signal] - passed to every Compose read
 * @return {Promise<string|null>} one of NODE_STATE, or null
 */
export default async function readNodeState(config, {
  dockerCompose, getConfigProfiles, signal,
}) {
  const signalOption = signal ? { signal } : {};

  try {
    if (await dockerCompose.isNodeRunning(config, { serviceNames: ['gateway'], ...signalOption })) {
      return NODE_STATE.RUNNING;
    }

    if (!await dockerCompose.isNodeRunning(config, { profiles: [], ...signalOption })) {
      return NODE_STATE.STOPPED;
    }

    if (!await dockerCompose.isNodeRunning(config, { serviceNames: ['core'], ...signalOption })) {
      return null;
    }

    const platformProfiles = getConfigProfiles(config, { includeAll: true })
      .filter((profile) => profile.startsWith('platform'));

    // An empty selection asks about every service, Core included, so a node
    // without Platform would read as Platform running beside a stopped gateway.
    if (platformProfiles.length === 0) {
      return null;
    }

    return await dockerCompose.isNodeRunning(config, { profiles: platformProfiles, ...signalOption })
      ? NODE_STATE.GATEWAY_STOPPED
      : NODE_STATE.PLATFORM_STOPPED;
  } catch {
    return null;
  }
}
