import fs from 'fs';
import path from 'path';
import getBaseConfigFactory from '../../../../configs/defaults/getBaseConfigFactory.js';
import getLocalConfigFactory from '../../../../configs/defaults/getLocalConfigFactory.js';
import getMainnetConfigFactory from '../../../../configs/defaults/getMainnetConfigFactory.js';
import getTestnetConfigFactory from '../../../../configs/defaults/getTestnetConfigFactory.js';
import getConfigFileMigrationsFactory from '../../../../configs/getConfigFileMigrationsFactory.js';
import getConfigFormatVersion from '../../../../src/config/configFile/getConfigFormatVersion.js';
import migrateConfigFileFactory from '../../../../src/config/configFile/migrateConfigFileFactory.js';
import { PACKAGE_ROOT_DIR } from '../../../../src/constants.js';
import renderServiceTemplatesFactory from '../../../../src/templates/renderServiceTemplatesFactory.js';
import renderTemplateFactory from '../../../../src/templates/renderTemplateFactory.js';

describe('Tenderdash mempool budget', () => {
  const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));
  const mempoolPath = 'platform.drive.tenderdash.mempool';
  // What `maxTxsBytes` was by default before the migration of 5.2.0-dev.2.
  const previousDefaultMaxTxsBytes = 1073741824;
  // The config format of the release before that migration.
  const previousFormatVersion = '5.1.1';

  const getBaseConfig = getBaseConfigFactory();
  const defaults = new Map([
    ['base', getBaseConfig()],
    ['local', getLocalConfigFactory(getBaseConfig)()],
    ['testnet', getTestnetConfigFactory(null, getBaseConfig)()],
    ['mainnet', getMainnetConfigFactory(null, getBaseConfig)()],
  ]);
  const getMigrations = getConfigFileMigrationsFactory(null, defaults);
  const migrateConfigFile = migrateConfigFileFactory(getMigrations);
  const render = renderServiceTemplatesFactory(renderTemplateFactory());

  /**
   * The value the Tenderdash config rendered from `config` gives `option`.
   *
   * @param {Config} config
   * @param {string} option
   * @return {number}
   */
  function rendered(config, option) {
    const line = render(config)['platform/drive/tenderdash/config.toml']
      .split('\n')
      .find((candidate) => candidate.startsWith(`${option} = `));

    return Number(line.slice(`${option} = `.length));
  }

  /**
   * The stored options of a default config as a node configured by the previous
   * release holds them.
   *
   * @param {string} name
   * @param {number} [maxTxsBytes]
   * @return {Object}
   */
  function optionsBeforeMigration(name, maxTxsBytes = previousDefaultMaxTxsBytes) {
    const options = defaults.get(name).getStoredOptions();
    options.platform.drive.tenderdash.mempool.maxTxsBytes = maxTxsBytes;

    return options;
  }

  function migrate(configs, fromVersion = previousFormatVersion) {
    return migrateConfigFile({ configFormatVersion: fromVersion, configs }, fromVersion, version);
  }

  for (const [name, config] of defaults) {
    describe(`${name} defaults`, () => {
      const blockBytes = Number(
        config.get('platform.drive.tenderdash.genesis.consensus_params.block.max_bytes'),
      );

      it('should render the byte budget and the transaction count the config holds', () => {
        expect(rendered(config, 'max-txs-bytes')).to.equal(config.get(`${mempoolPath}.maxTxsBytes`));
        expect(rendered(config, 'size')).to.equal(config.get(`${mempoolPath}.size`));
      });

      it('should hold pending transactions to the bytes of 50 full blocks', () => {
        expect(rendered(config, 'max-txs-bytes')).to.equal(50 * blockBytes);
      });

      it('should let the byte budget bound a mempool of the largest transactions', () => {
        // Without it the count alone would allow this many bytes.
        const bytesTheCountAllows = rendered(config, 'size') * rendered(config, 'max-tx-bytes');

        expect(rendered(config, 'max-txs-bytes')).to.be.below(bytesTheCountAllows);
      });

      it('should hold as many transactions of the previous largest size as before', () => {
        // 20480 bytes, the largest state transition through protocol version 15:
        // the count, not the byte budget, is what bounds a mempool of them.
        const previousLargestTransaction = 20480;

        expect(rendered(config, 'max-txs-bytes'))
          .to.be.at.least(rendered(config, 'size') * previousLargestTransaction);
      });
    });
  }

  describe('migration', () => {
    it('should lower the previous default byte budget in every config', () => {
      const migrated = migrate({
        base: optionsBeforeMigration('base'),
        local: optionsBeforeMigration('local'),
        testnet: optionsBeforeMigration('testnet'),
        mainnet: optionsBeforeMigration('mainnet'),
        custom: optionsBeforeMigration('mainnet'),
      });

      for (const name of ['base', 'local', 'testnet', 'mainnet', 'custom']) {
        expect(migrated.configs[name].platform.drive.tenderdash.mempool.maxTxsBytes)
          .to.equal(defaults.get('base').get(`${mempoolPath}.maxTxsBytes`));
      }
    });

    it('should lower the previous default in a config a development build stamped 5.2.0-dev.1', () => {
      // Such a config has run the entry that re-renders `max-tx-bytes`, which
      // changed no stored option, and still holds 1 GiB.
      const migrated = migrate({ mainnet: optionsBeforeMigration('mainnet') }, '5.2.0-dev.1');

      expect(migrated.configs.mainnet.platform.drive.tenderdash.mempool.maxTxsBytes)
        .to.equal(defaults.get('mainnet').get(`${mempoolPath}.maxTxsBytes`));
    });

    it('should change no other mempool option', () => {
      const before = optionsBeforeMigration('mainnet').platform.drive.tenderdash.mempool;

      const migrated = migrate({ mainnet: optionsBeforeMigration('mainnet') });

      expect(migrated.configs.mainnet.platform.drive.tenderdash.mempool).to.deep.equal({
        ...before,
        maxTxsBytes: defaults.get('mainnet').get(`${mempoolPath}.maxTxsBytes`),
      });
    });

    for (const chosen of [52428800, 536870912, 2147483648]) {
      it(`should keep a byte budget of ${chosen} an operator chose`, () => {
        const migrated = migrate({ mainnet: optionsBeforeMigration('mainnet', chosen) });

        expect(migrated.configs.mainnet.platform.drive.tenderdash.mempool.maxTxsBytes)
          .to.equal(chosen);
      });
    }

    it('should leave configs without a Tenderdash mempool as they are', () => {
      const migrated = migrate({
        withoutPlatform: {},
        withoutMempool: { platform: { drive: { tenderdash: {} } } },
      });

      // Only the Platform options are compared: a later entry seeds options of
      // its own into every config.
      expect(migrated.configs.withoutPlatform).to.not.have.property('platform');
      expect(migrated.configs.withoutMempool.platform).to.deep.equal({ drive: { tenderdash: {} } });
    });

    it('should not run again on a migrated config', () => {
      const migrated = migrate({ mainnet: optionsBeforeMigration('mainnet') });
      expect(migrated.configFormatVersion)
        .to.equal(getConfigFormatVersion(getMigrations(), version));

      // An operator who sets the previous default after the migration keeps it.
      migrated.configs.mainnet.platform.drive.tenderdash.mempool
        .maxTxsBytes = previousDefaultMaxTxsBytes;
      const again = migrateConfigFile(migrated, migrated.configFormatVersion, version);

      expect(again.configs.mainnet.platform.drive.tenderdash.mempool.maxTxsBytes)
        .to.equal(previousDefaultMaxTxsBytes);
    });
  });
});
