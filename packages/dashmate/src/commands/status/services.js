import chalk from 'chalk';
import { Flags } from '@oclif/core';
import { OUTPUT_FORMATS } from '../../constants.js';
import ConfigBaseCommand from '../../oclif/command/ConfigBaseCommand.js';
import printArrayOfObjects from '../../printers/printArrayOfObjects.js';

export default class ServicesStatusCommand extends ConfigBaseCommand {
  static description = 'Show service status details';

  static flags = {
    ...ConfigBaseCommand.flags,
    format: Flags.string({
      description: 'display output format',
      default: OUTPUT_FORMATS.PLAIN,
      options: Object.values(OUTPUT_FORMATS),
    }),
  };

  /**
   * @param {Object} args
   * @param {Object} flags
   * @param {DockerCompose} dockerCompose
   * @param {Config} config
   * @param {getServicesScope} getServicesScope
   * @return {Promise<void>}
   */
  async runWithDependencies(
    args,
    flags,
    dockerCompose,
    config,
    getServicesScope,
  ) {
    const scope = await getServicesScope(config);

    const outputRows = [];

    for (const [serviceName, service] of Object.entries(scope)) {
      const {
        title, containerId, image, status,
      } = service;
      if (flags.format === OUTPUT_FORMATS.PLAIN) {
        let statusText;
        if (status) {
          statusText = (status === 'running' ? chalk.green : chalk.red)(status);
        }

        const target = service.preparedImageId ? 'prepared' : 'unknown';
        outputRows.push({
          Service: title || 'n/a',
          'Container ID': containerId ? containerId.slice(0, 12) : 'n/a',
          Image: image || 'n/a',
          Status: statusText || 'n/a',
          ...(service.authority && {
            Authority: service.authority,
            Floor: service.floor ?? 'n/a',
            Target: service.restartNeeded ? 'restart needed' : target,
            Note: service.note ?? '',
          }),
        });
      } else {
        outputRows.push({
          ...service,
          service: serviceName,
          containerId,
          image,
          status,
        });
      }
    }

    printArrayOfObjects(outputRows, flags.format);
  }
}
