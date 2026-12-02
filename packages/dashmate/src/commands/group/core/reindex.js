import { Listr } from 'listr2';

import { Flags } from '@oclif/core';
import GroupBaseCommand from '../../../oclif/command/GroupBaseCommand.js';
import MuteOneLineError from '../../../oclif/errors/MuteOneLineError.js';
import ReindexConfigRestoreError from '../../../core/ReindexConfigRestoreError.js';
import printUnwrapped from '../../../oclif/errors/printUnwrapped.js';

export default class GroupReindexCommand extends GroupBaseCommand {
  // Reindex temporarily replaces each Core service configuration, so other
  // configuration renderers must wait until it restores the ordinary files.
  static mutatesConfig = true;

  static description = 'Reindex group Core data';

  static flags = {
    ...GroupBaseCommand.flags,
    verbose: Flags.boolean({ char: 'v', description: 'use verbose mode for output', default: false }),
    detach: Flags.boolean({
      char: 'd',
      description: 'run the reindex process in the background',
      default: false,
    }),
    force: Flags.boolean({
      char: 'f',
      description: 'reindex already running node without confirmation',
      default: false,
    }),
  };

  /**
   * @param {Object} args
   * @param {Object} flags
   * @param {reindexNodeTask} reindexNodeTask
   * @param {createRpcClient} createRpcClient
   * @param {dockerCompose} dockerCompose
   * @param {ConfigFile} configFile
   * @param {Config[]} configGroup
   * @param {assertPlatformCanStart} assertPlatformCanStart
   * @return {Promise<void>}
   */
  async runWithDependencies(
    args,
    {
      verbose: isVerbose,
      detach: isDetach,
      force: isForce,
    },
    reindexNodeTask,
    createRpcClient,
    dockerCompose,
    configFile,
    configGroup,
    assertPlatformCanStart,
  ) {
    // Every member before any is touched: the reindex stops and starts them
    // one by one, and a member that cannot start again would be found only
    // after the ones before it went down.
    try {
      await configGroup.reduce(
        (checked, config) => checked.then(() => assertPlatformCanStart(config)),
        Promise.resolve(),
      );
    } catch (e) {
      throw printUnwrapped(e);
    }

    const tasks = new Listr(
      [
        {
          title: 'Check services are not running',
          skip: (ctx) => ctx.isForce,
          task: async (ctx, task) => {
          // Check if any of group nodes started
            const isRunning = await configGroup
              .reduce(async (acc, config) => (await acc || dockerCompose
                .isNodeRunning(config)), false);

            let header;

            if (isRunning) {
              header = 'Node group is running. The group nodes will be unavailable until reindex is complete.\n';
            } else {
              header = 'Node group is stopped. The group nodes will be started in order to complete reindex.\n';
            }

            const agreement = await task.prompt({
              type: 'toggle',
              name: 'confirm',
              header,
              message: 'Start reindex?',
              enabled: 'Yes',
              disabled: 'No',
            });

            if (!agreement) {
              throw new Error('Operation is cancelled');
            }
          },
        },
        {
          title: 'Reindex Core services',
          task: (ctx, task) => {
            if (ctx.isDetach) {
            // eslint-disable-next-line no-param-reassign
              task.title = 'Start Core services in reindex mode';
            }

            // Skip prompt for specific node
            ctx.isForce = true;

            return new Listr(configGroup.map((config) => ({
              task: () => reindexNodeTask(config),
            })));
          },
        },
      ],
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
        isForce,
        isDetach,
        isVerbose,
      });
    } catch (e) {
      if (e instanceof ReindexConfigRestoreError) {
        throw printUnwrapped(e);
      }
      throw new MuteOneLineError(e);
    }
  }
}
