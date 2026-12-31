import { Flags } from '@oclif/core';
import chalk from 'chalk';
import { inspect } from 'util';
import { OUTPUT_FORMATS } from '../../constants.js';
import annotateDerivedDefaults from '../../config/annotateDerivedDefaults.js';
import ConfigBaseCommand from '../../oclif/command/ConfigBaseCommand.js';

export default class ConfigCommand extends ConfigBaseCommand {
  static description = 'Show default config';

  static flags = {
    raw: Flags.boolean({
      description: 'show stored values instead of effective ones',
      default: false,
    }),
    format: Flags.string({
      description: 'display output format',
      default: OUTPUT_FORMATS.PLAIN,
      options: Object.values(OUTPUT_FORMATS),
    }),
    ...ConfigBaseCommand.flags,
  };

  /**
   * @param {Object} args
   * @param {Object} flags
   * @param {Config} config
   * @return {Promise<void>}
   */
  async runWithDependencies(
    args,
    {
      format,
      raw,
    },
    config,
  ) {
    const options = raw ? config.getStoredOptions() : config.getOptions();

    let output;
    if (format === OUTPUT_FORMATS.JSON) {
      // No heading and no annotations on purpose: this output is parsed by other tools.
      output = JSON.stringify(options, null, 2);
    } else {
      const configOptions = inspect(
        raw ? options : annotateDerivedDefaults(config, options),
        { depth: Infinity, colors: chalk.supportsColor },
      );

      output = `${config.getName()} config:\n\n${configOptions}`;
    }

    // eslint-disable-next-line no-console
    console.log(output);

    return options;
  }
}
