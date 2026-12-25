import * as glob from 'glob';
import {
  DEFAULT_INITIAL_PROTOCOL_VERSION, NETWORK_DEVNET, NETWORK_LOCAL, TEMPLATES_DIR,
} from '../constants.js';
import ensureTenderdashNodeKey from '../tenderdash/ensureTenderdashNodeKey.js';
import filterTenderdashSeeds, { getTenderdashSeedNodeIds } from '../tenderdash/filterTenderdashSeeds.js';

/**
 * @param {renderTemplate} renderTemplate
 * @return {renderServiceTemplates}
 */
export default function renderServiceTemplatesFactory(renderTemplate) {
  /**
   * Render templates for services
   *
   * @typedef {renderServiceTemplates}
   * @param {Config} config
   * @param {Object} [scope] - which service files to render, all by default
   * @param {string[]} [scope.skipDirectories] - top-level directories of the
   *  templates whose files are not rendered
   *
   * @return {Object<string,string>}
   */
  function renderServiceTemplates(config, { skipDirectories = [] } = {}) {
    // Prevent node_key.json from containing the literal string "null".
    ensureTenderdashNodeKey(config);

    const { options } = config;
    const tenderdash = options.platform?.drive?.tenderdash;
    const [nodeId = null] = getTenderdashSeedNodeIds(tenderdash?.node);
    const tenderdashBootstrapSeeds = filterTenderdashSeeds(tenderdash?.p2p?.seeds, nodeId);
    let tenderdashGenesis = tenderdash?.genesis;
    if ((options.network === NETWORK_LOCAL || options.network === NETWORK_DEVNET)
      && tenderdashGenesis?.app_state === undefined) {
      // Local and devnet configs without an explicit version may pin it in legacy genesis.
      const legacy = Number(tenderdashGenesis?.consensus_params?.version?.app_version);
      const legacyVersion = Number.isSafeInteger(legacy) && legacy > 0 ? legacy : undefined;
      const initialProtocolVersion = tenderdash?.initialProtocolVersion
        ?? legacyVersion ?? DEFAULT_INITIAL_PROTOCOL_VERSION;
      const appState = { version: 1, initial_protocol_version: initialProtocolVersion };
      tenderdashGenesis = {
        ...tenderdashGenesis,
        app_state: Buffer.from(JSON.stringify(appState)).toString('base64'),
      };
    }
    const variables = { ...options, tenderdashBootstrapSeeds, tenderdashGenesis };

    const templatePaths = glob.sync(`${TEMPLATES_DIR}/**/*.dot`, {
      ignore: {
        // Ignore manual rendered templates
        ignored: (p) => p.name.startsWith('_'),
      },
    });

    const configFiles = {};
    for (const templatePath of templatePaths) {
      const configPath = templatePath
        .substring(TEMPLATES_DIR.length + 1)
        .replace('.dot', '');

      if (skipDirectories.includes(configPath.split('/')[0])) {
        continue;
      }

      configFiles[configPath] = renderTemplate(templatePath, variables);
    }

    return configFiles;
  }

  return renderServiceTemplates;
}
