import { Args } from '@oclif/core';
import ConfigBaseCommand from '../../oclif/command/ConfigBaseCommand.js';
import Config from '../../config/Config.js';
import InvalidOptionPathError from '../../config/errors/InvalidOptionPathError.js';
import { NETWORK_LOCAL } from '../../constants.js';
import detectInstallMethod, { INSTALL_METHODS } from '../../update/detectInstallMethod.js';
import { getAutoUpdateActivation, NPM_MIGRATION } from '../../update/autoUpdateScheduler.js';
import ensureTenderdashNodeKey from '../../tenderdash/ensureTenderdashNodeKey.js';

export default class ConfigSetCommand extends ConfigBaseCommand {
  static description = `Set config option

Sets a configuration option in the default config
`;

  static flags = {
    ...ConfigBaseCommand.flags,
  };

  static args = {
    option: Args.string({
      name: 'option',
      required: true,
      description: 'option path',
    }),
    value: Args.string({
      name: 'value',
      required: true,
      description: 'the option value',
    }),
  };

  async autoUpdateActivation(homeDir) {
    return getAutoUpdateActivation(homeDir);
  }

  /**
   * @param args
   * @param flags
   * @param {Config} config
   * @return {Promise<void>}
   */
  async runWithDependencies(
    {
      option: optionPath,
      value: optionValue,
    },
    flags,
    config,
    configFileRepository,
    writeConfigTemplates,
    homeDir,
  ) {
    // Validate the path against the schema, not against the currently-set
    // value. `config.get(...)` would throw `InvalidOptionPathError` for any
    // key inside a map-shaped property (e.g. `…buildArgs.SDK_TEST_DATA`)
    // because the value doesn't exist yet — that gate is the wrong shape for
    // schemas that use `additionalProperties: <schema>` to model open maps.
    // `Config.isSchemaPathAllowed` walks the schema and permits descent into
    // both typed `properties` and `additionalProperties` value schemas.
    if (!Config.isSchemaPathAllowed(optionPath)) {
      throw new InvalidOptionPathError(optionPath);
    }

    let value;

    try {
      value = JSON.parse(optionValue);
    } catch {
      value = optionValue;
    }

    // Read, change and save in one locked step, against the config name resolved
    // for this command rather than re-resolving the default, which another
    // process may have changed. Mutating the copy loaded at startup and saving it
    // on exit would write a snapshot that is already out of date, reverting
    // anything saved in between.
    const configName = config.getName();
    const requestedMode = {
      dashmate: value?.autoUpdate?.mode,
      'dashmate.autoUpdate': value?.mode,
      'dashmate.autoUpdate.mode': value,
    }[optionPath];
    if (requestedMode && requestedMode !== 'off' && (await detectInstallMethod()).method === INSTALL_METHODS.NPM) {
      throw new Error(NPM_MIGRATION);
    }
    let network;

    configFileRepository.update((freshConfigFile) => {
      const freshConfig = freshConfigFile.getConfig(configName);

      freshConfig.set(optionPath, value);
      network = freshConfig.get('network');

      // Enabling platform on a fullnode, or leaving masternode mode, needs a
      // node identity saved before the service files are rendered.
      ensureTenderdashNodeKey(freshConfig);
    }, {
      // Rendered after saving and inside the lock, so two commands changing the
      // same config cannot save in one order and render in the other.
      onSaved: (freshConfigFile) => writeConfigTemplates(freshConfigFile.getConfig(configName)),
    });

    // eslint-disable-next-line no-console
    console.log(`${optionPath} set to ${optionValue}`);

    if (!['dashmate.autoUpdate', 'dashmate.autoUpdate.mode'].includes(optionPath)) {
      return;
    }
    const mode = optionPath === 'dashmate.autoUpdate.mode' ? value : value?.mode;
    if (mode && mode !== 'off') {
      if (network === NETWORK_LOCAL) {
        process.stderr.write('Automatic updates ignore local network configs.\n');
      } else {
        try {
          const activation = await this.autoUpdateActivation(homeDir);
          const label = /^\d+ /.test(activation)
            ? 'Activate automatic updates by adding this line with crontab -e.'
            : 'Activate automatic updates with this command.';
          process.stderr.write(`${label}\n${activation}\n`);
        } catch (error) {
          process.stderr.write(`${error.message}\n`);
        }
        if (mode === 'minor' || mode === 'major') {
          process.stderr.write('This policy allows unattended protocol upgrades and may upgrade Dash Core.\n');
        }
        if (mode === 'major') {
          process.stderr.write('Major releases may include breaking changes.\n');
        }
      }
    }
  }
}
