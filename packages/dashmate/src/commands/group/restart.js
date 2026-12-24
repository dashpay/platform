import { Flags } from '@oclif/core';
import { Listr } from 'listr2';
import GroupBaseCommand from '../../oclif/command/GroupBaseCommand.js';
import MuteOneLineError from '../../oclif/errors/MuteOneLineError.js';
import selectGroupBuildConfigs from '../../util/selectGroupBuildConfigs.js';
import printUnwrapped from '../../oclif/errors/printUnwrapped.js';

export default class GroupRestartCommand extends GroupBaseCommand {
  static description = 'Restart group nodes';

  static flags = {
    ...GroupBaseCommand.flags,
    safe: Flags.boolean({
      char: 's',
      description: 'wait for dkg before stop',
      default: false,
    }),
  };

  /**
   * @param {Object} args
   * @param {Object} flags
   * @param {DockerCompose} dockerCompose
   * @param {stopNodeTask} stopNodeTask
   * @param {startGroupNodesTask} startGroupNodesTask
   * @param {buildServicesTask} buildServicesTask
   * @param {Config[]} configGroup
   * @param {assertPlatformCanStart} assertPlatformCanStart
   * @return {Promise<void>}
   */
  async runWithDependencies(
    args,
    {
      safe: isSafe,
      verbose: isVerbose,
    },
    dockerCompose,
    stopNodeTask,
    startGroupNodesTask,
    buildServicesTask,
    configGroup,
    assertPlatformCanStart,
  ) {
    // Every member before any is stopped: a restart that cannot start again
    // would leave the group down.
    try {
      await configGroup.reduce(
        (checked, config) => checked.then(() => assertPlatformCanStart(config)),
        Promise.resolve(),
      );
    } catch (e) {
      throw printUnwrapped(e);
    }

    const groupName = configGroup[0].get('group');

    let buildConfigs;

    try {
      buildConfigs = selectGroupBuildConfigs(configGroup);
    } catch (e) {
      throw new MuteOneLineError(e);
    }

    const tasks = new Listr(
      {
        title: `Restart ${groupName} nodes`,
        task: async () => (
          new Listr([
            {
              // An image built from local sources is in no registry, so the
              // pull below cannot confirm it. Building before the group is
              // stopped is what keeps a build failure from leaving it down
              enabled: () => buildConfigs.length > 0,
              title: 'Build services',
              task: (ctx) => {
                // The group start builds the same images, and would otherwise
                // repeat the whole build on every restart
                ctx.skipBuildServices = true;

                return new Listr(buildConfigs.map((config) => ({
                  title: `Build ${config.getName()} services`,
                  task: () => buildServicesTask(config),
                })));
              },
            },
            {
              // Every node's images must be fetched before the first node is
              // stopped, otherwise a failed pull leaves the group stopped
              title: 'Pull missing images',
              task: async (ctx, task) => {
                ctx.imagePins = new Map();
                await dockerCompose.pullMissingImages(configGroup, {
                  prepared: ctx.imagePins,
                  onProgress: (message) => {
                    // eslint-disable-next-line no-param-reassign
                    task.output = message;
                  },
                });
                for (const config of configGroup) {
                  if (config.get('core.local.chain.imageId')) {
                    await dockerCompose.guardLocalCore(config, ctx.imagePins.get(config.getName()));
                  }
                }
              },
            },
            {
              title: 'Stop nodes',
              task: () => (
                // So we stop the miner first, as there's a chance that MNs will get banned
                // if the miner is still running when stopping them
                new Listr(configGroup.reverse().map((config) => ({
                  title: `Stop ${config.getName()} node`,
                  task: () => stopNodeTask(config),
                })))
              ),
            },
            {
              title: 'Start nodes',
              task: () => startGroupNodesTask(configGroup),
            },
          ])
        ),
      },
      {
        renderer: isVerbose ? 'verbose' : 'default',
        rendererOptions: {
          showTimer: isVerbose,
          clearOutput: false,
          collapse: false,
          showSubtasks: true,
        },
      },
    );

    try {
      await tasks.run({
        isVerbose,
        isSafe,
      });
    } catch (e) {
      throw new MuteOneLineError(e);
    }
  }
}
