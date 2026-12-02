import { Listr } from 'listr2';
import { Observable } from 'rxjs';
import path from 'path';
import { TEMPLATES_DIR } from '../../constants.js';
import CoreService from '../../core/CoreService.js';
import sanitizeRemoteText from '../../util/sanitizeRemoteText.js';

/**
 * @param {DockerCompose} dockerCompose
 * @param {startNodeTask} startNodeTask
 * @param {restartNodeTask} restartNodeTask
 * @param {waitForCoreStart} waitForCoreStart
 * @param {waitForCoreSync} waitForCoreSync
 * @param {createRpcClient} createRpcClient
 * @param {renderTemplate} renderTemplate
 * @param {renderServiceTemplates} renderServiceTemplates
 * @param {writeServiceConfigs} writeServiceConfigs
 * @param {getConnectionHost} getConnectionHost
 * @param {Docker} docker
 * @return {reindexNodeTask}
 */
export default function reindexNodeTaskFactory(
  dockerCompose,
  startNodeTask,
  restartNodeTask,
  waitForCoreStart,
  waitForCoreSync,
  createRpcClient,
  renderTemplate,
  renderServiceTemplates,
  writeServiceConfigs,
  getConnectionHost,
  docker,
) {
  /**
   * Gets dashcore docker container from the node
   * @param config
   * @return {Promise<null|Container>}
   */
  async function getCoreContainer(config) {
    const [containerId] = await dockerCompose
      .getContainerIds(config, {
        all: true,
        filterServiceNames: 'core',
      });

    if (!containerId) {
      return null;
    }

    return docker.getContainer(containerId);
  }

  /**
   * @typedef {reindexNodeTask}
   * @param {Config} config
   */
  function reindexNodeTask(config) {
    const configPath = 'core/dash.conf';
    const templatePath = path.join(TEMPLATES_DIR, `${configPath}.dot`);
    let restoreRequired = false;

    function enableReindex() {
      const content = renderTemplate(templatePath, { ...config.options, reindex: true });
      restoreRequired = true;
      writeServiceConfigs(config.getName(), { [configPath]: content });
    }

    // Listr awaits a nested list's run method. Catching there preserves both
    // normal subtask rendering and the original error from a failing subtask.
    class ReindexTasks extends Listr {
      async run(context) {
        try {
          return await super.run(context);
        } catch (error) {
          if (restoreRequired) {
            try {
              writeServiceConfigs(config.getName(), { [configPath]: renderTemplate(templatePath, config.options) });
              restoreRequired = false;
            } catch (restoreError) {
              throw new AggregateError(
                [error, restoreError],
                `${sanitizeRemoteText(error.message)}; failed to restore ${configPath}: ${sanitizeRemoteText(restoreError.message)}`,
              );
            }
          }
          throw error;
        }
      }
    }

    return new ReindexTasks([
      {
        title: 'Check services are not running',
        enabled: (ctx) => !ctx.isForce,
        task: async (ctx, task) => {
          const isNodeRunning = await dockerCompose.isNodeRunning(config);

          let header;
          if (isNodeRunning) {
            header = 'Node found running. The node will be unavailable until reindex is complete.\n';
          } else {
            header = 'Node is not running. The node will be automatically started and available after reindex is complete.\n';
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
        title: 'Start Core in reindex mode',
        task: async () => {
          const start = () => startNodeTask(config, enableReindex);
          if (await dockerCompose.isNodeRunning(config)) {
            return restartNodeTask(config, start);
          }
          return start();
        },
      },
      {
        title: 'Wait for Core start',
        task: async (ctx) => {
          // Wait until Core is started
          const rpcClient = createRpcClient({
            port: config.get('core.rpc.port'),
            user: 'dashmate',
            pass: config.get('core.rpc.users.dashmate.password'),
            host: await getConnectionHost(config, 'core', 'core.rpc.host'),
          });

          const container = await getCoreContainer(config);

          if (!container) {
            throw new Error('Core container not found');
          }

          ctx.coreService = new CoreService(config, rpcClient, container);

          await waitForCoreStart(ctx.coreService, 300, 2000);

          // When Core is started remove reindex=1 from dashd.conf
          // rendering service templates without additional variables
          const configFiles = renderServiceTemplates(config);
          writeServiceConfigs(config.getName(), configFiles);
          restoreRequired = false;
        },
      },
      {
        title: 'Reindex Core',
        enabled: (ctx) => !ctx.isDetached,
        task: async (ctx) => new Observable(async (observer) => {
          // Show reindex progeress if not detached
          observer.next('Starting reindex...');

          await waitForCoreSync(ctx.coreService, (verificationProgress) => {
            const { percent, blocks, headers } = verificationProgress;

            observer.next(`${(percent * 100).toFixed(1)}%, ${blocks} / ${headers}`);
          });

          await new Promise((res) => { setTimeout(res, 2000); });

          observer.complete();
        }),
      },
    ]);
  }

  return reindexNodeTask;
}
