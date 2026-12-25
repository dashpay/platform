import { Listr } from 'listr2';
import isServiceBuildRequired from '../../util/isServiceBuildRequired.js';

/**
 * @param {startNodeTask} startNodeTask
 * @param {stopNodeTask} stopNodeTask
 * @param {buildServicesTask} buildServicesTask
 * @param {DockerCompose} dockerCompose
 * @param {getConfigProfiles} getConfigProfiles
 * @return {restartNodeTask}
 */
export default function restartNodeTaskFactory(
  startNodeTask,
  stopNodeTask,
  buildServicesTask,
  dockerCompose,
  getConfigProfiles,
) {
  function selectPlatformProfiles(config) {
    return getConfigProfiles(config)
      .filter((profile) => profile.startsWith('platform'));
  }

  /**
   * Restart node
   * @typedef {restartNodeTask}
   *
   * @param {Config} config
   * @param {Object} [options]
   * @param {boolean} [options.skipPullMissingImages=false]
   * @param {function} [options.beforeStop] Final check after waiting for a safe stop
   *
   * @return {Listr}
   */
  function restartNodeTask(config, { skipPullMissingImages = false, beforeStop, noFollow = false } = {}) {
    let startTask;
    return new Listr([
      {
        enabled: () => isServiceBuildRequired(config),
        task: (ctx) => {
          ctx.skipBuildServices = true;

          return buildServicesTask(config);
        },
      },
      {
        // Missing images must be fetched while the node is still running,
        // otherwise a failed pull leaves it stopped
        title: 'Pull missing images',
        enabled: () => !skipPullMissingImages,
        task: (ctx, task) => {
          ctx.imagePins ??= new Map();
          // Pull only what the following start is going to create
          const profiles = ctx.platformOnly ? selectPlatformProfiles(config) : [];

          return dockerCompose.pullMissingImages(config, {
            profiles,
            prepared: ctx.imagePins,
            ...(ctx.dkgSignal ? { signal: ctx.dkgSignal } : {}),
            onProgress: (message) => {
              // eslint-disable-next-line no-param-reassign
              task.output = message;
            },
          });
        },
      },
      // Titled, because listr leaves out a subtree whose tasks all lack one,
      // and with it what stopping prints while it waits or why it failed.
      {
        title: 'Stop node',
        task: () => {
          // Constructing the start task prepares its mounts. Keep failures before stop.
          startTask = startNodeTask(config, ...(noFollow ? [{ noFollow }] : []));
          return beforeStop ? stopNodeTask(config, { beforeStop }) : stopNodeTask(config);
        },
      },
      {
        title: 'Start node',
        task: () => startTask,
      },
    ]);
  }

  return restartNodeTask;
}
