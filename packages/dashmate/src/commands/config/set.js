import { Args } from '@oclif/core';
import { servicePaths } from '../../update/images/services.js';
import { appliesOverride, isLockDefault, splitReference } from '../../update/images/resolve.js';
import { loadImageLock } from '../../update/images/lock.js';
import { SCOPED_REPOSITORIES } from '../../update/images/scopes.js';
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

  detectInstall = detectInstallMethod;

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
    if (requestedMode && requestedMode !== 'off' && (await this.detectInstall()).method === INSTALL_METHODS.NPM) {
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
      const affected = Object.entries(servicePaths).filter(([, base]) => {
        const imagePath = `${base}.docker.image`;
        return imagePath === optionPath || imagePath.startsWith(`${optionPath}.`);
      });
      const lock = affected.length ? loadImageLock().lock : null;
      for (const [key, base] of affected) {
        const imagePath = `${base}.docker.image`;
        const image = freshConfig.get(imagePath);
        const stored = freshConfig.getStored(imagePath);
        const track = splitReference(image);
        if (!track.digest) { track.tag ??= 'latest'; }
        let requirement;
        if (freshConfig.get(`${base}.docker`).build?.enabled) {
          requirement = 'the service uses its local build';
        } else if (isLockDefault(key, stored, image, lock.images[key])) {
          requirement = 'the package image lock supplies the digest';
        } else if (track.repository === 'dashpay/dashd' && appliesOverride(track, lock.images.core.override)) {
          requirement = 'the package Core override supplies the digest';
        } else if (SCOPED_REPOSITORIES.has(track.repository)) {
          requirement = 'a verified image matching this reference is required';
          if (freshConfig.get(`${base}.docker.allowUnverified`)) {
            requirement += '; an unsigned image is allowed only if no verified pin exists';
          }
        } else {
          requirement = freshConfig.get(`${base}.docker.allowUnverified`) ? 'the custom image will run unverified'
            : 'allowUnverified must be enabled for this custom image';
        }
        process.stderr.write(`Next update for ${key}: ${requirement}.\n`);
      }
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
          if (activation) { process.stderr.write(`Activate automatic updates with this command.\n${activation}\n`); }
        } catch (error) {
          process.stderr.write(`${error.message}\n`);
        }
        if (mode === 'patches') {
          process.stderr.write("This mode also installs patch releases without asking, 6 hours after this host first sees two maintainers' signatures.\n");
        }
        if (mode === 'all') {
          process.stderr.write('This mode installs every final release without asking, including ones that change the protocol, upgrade Dash Core or contain breaking changes.\n');
        }
      }
    }
  }
}
