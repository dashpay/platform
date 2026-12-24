import fs from 'fs';
import path from 'path';
import semver from 'semver';
import getBaseConfigFactory from '../../../../configs/defaults/getBaseConfigFactory.js';
import getLocalConfigFactory from '../../../../configs/defaults/getLocalConfigFactory.js';
import getConfigFileMigrationsFactory from '../../../../configs/getConfigFileMigrationsFactory.js';
import InvalidOptionError from '../../../../src/config/errors/InvalidOptionError.js';
import getConfigFormatVersion from '../../../../src/config/configFile/getConfigFormatVersion.js';
import migrateConfigFileFactory from '../../../../src/config/configFile/migrateConfigFileFactory.js';
import { PACKAGE_ROOT_DIR } from '../../../../src/constants.js';

describe('Tenderdash image migration', () => {
  const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));
  const getBaseConfig = getBaseConfigFactory();
  const base = getBaseConfig();
  const local = getLocalConfigFactory(getBaseConfig)();
  const defaults = new Map([
    ...['base', 'mainnet', 'testnet'].map((name) => [name, base]),
    ['local', local],
  ]);
  const getMigrations = getConfigFileMigrationsFactory(null, defaults);
  const migrateConfigFile = migrateConfigFileFactory(getMigrations);

  it('should use the Tenderdash 2.1 image for new configurations', () => {
    expect(base.get('platform.drive.tenderdash.docker.image')).to.equal('dashpay/tenderdash:2.1');
  });

  it('should produce a config format past the Tenderdash migration while the package is at 5.1.2', () => {
    expect(semver.gte(getConfigFormatVersion(getMigrations(), '5.1.2'), '5.1.3-rc.1')).to.be.true();
  });

  for (const fromVersion of ['4.2.0-dev.1', '4.2.0-beta.3', '5.0.0-rc.3', '5.0.3', '5.1.0-dev.1', '5.1.0-rc.2', '5.1.0', '5.1.1', '5.1.2']) {
    it(`should migrate pinned images from config format ${fromVersion}`, () => {
      const configFileData = {
        configFormatVersion: fromVersion,
        configs: {
          mainnet: { platform: { drive: { tenderdash: { docker: { image: 'dashpay/tenderdash:2.0' } } } } },
          testnet: { platform: { drive: { tenderdash: { docker: { image: 'dashpay/tenderdash:2.0.0-dev.2' } } } } },
          withoutPlatform: {},
          withoutDocker: { platform: { drive: { tenderdash: {} } } },
        },
      };

      const migrated = migrateConfigFile(configFileData, fromVersion, version);

      for (const name of ['mainnet', 'testnet']) {
        expect(migrated.configs[name].platform.drive.tenderdash.docker.image)
          .to.equal('dashpay/tenderdash:2.1');
      }
      expect(migrated.configs.withoutPlatform).to.deep.equal({});
      expect(migrated.configs.withoutDocker).to.deep.equal({
        platform: { drive: { tenderdash: {} } },
      });
      // Stamped with the format this build produces: the newest migration while it is ahead
      // of the package version, the package version once a release has passed it.
      expect(migrated.configFormatVersion)
        .to.equal(getConfigFormatVersion(getMigrations(), version));
      expect(migrateConfigFile(migrated, migrated.configFormatVersion, version)).to.equal(migrated);
    });
  }

  it('should preserve custom and digest-pinned Tenderdash images on 5.1.3 migration', () => {
    const customImage = 'registry.example.org/custom/tenderdash:patched';
    const localImage = 'dashpay/tenderdash:2.0-local';
    const digestImage = 'dashpay/tenderdash:2.0@sha256:702848f38ac47bf02dced560c747cbabf617f2e9cf7760f758996105fb961b05';
    const configFileData = {
      configFormatVersion: '5.1.2',
      configs: {
        stock: { platform: { drive: { tenderdash: { docker: { image: 'dashpay/tenderdash:2.0' } } } } },
        stockDev: { platform: { drive: { tenderdash: { docker: { image: 'dashpay/tenderdash:2.0.0-dev.2' } } } } },
        custom: { platform: { drive: { tenderdash: { docker: { image: customImage } } } } },
        local: { platform: { drive: { tenderdash: { docker: { image: localImage } } } } },
        digest: { platform: { drive: { tenderdash: { docker: { image: digestImage } } } } },
      },
    };

    const migrated = migrateConfigFile(configFileData, '5.1.2', version);

    expect(migrated.configs.stock.platform.drive.tenderdash.docker.image)
      .to.equal('dashpay/tenderdash:2.1');
    expect(migrated.configs.stockDev.platform.drive.tenderdash.docker.image)
      .to.equal('dashpay/tenderdash:2.1');
    expect(migrated.configs.custom.platform.drive.tenderdash.docker.image)
      .to.equal(customImage);
    expect(migrated.configs.local.platform.drive.tenderdash.docker.image)
      .to.equal(localImage);
    expect(migrated.configs.digest.platform.drive.tenderdash.docker.image)
      .to.equal(digestImage);
  });

  describe('P2P settings Tenderdash 2.0 refuses to start with', () => {
    function migrateP2p(configs) {
      return migrateConfigFile({ configFormatVersion: '5.1.0-dev.1', configs }, '5.1.0-dev.1', version).configs;
    }

    function p2pConfig(network, p2p) {
      return { network, platform: { drive: { tenderdash: { docker: {}, p2p } } } };
    }

    it('should reject a zero maxPacketMsgPayloadSize', () => {
      const config = getBaseConfig();

      expect(() => config.set('platform.drive.tenderdash.p2p.maxPacketMsgPayloadSize', 0))
        .to.throw(InvalidOptionError);
    });

    it('should reset a zero maxPacketMsgPayloadSize to the network default', () => {
      const configs = migrateP2p({
        mainnet: p2pConfig('mainnet', { maxPacketMsgPayloadSize: 0 }),
        local: p2pConfig('local', { maxPacketMsgPayloadSize: 0 }),
        custom: p2pConfig('testnet', { maxPacketMsgPayloadSize: 4096 }),
      });

      expect(configs.mainnet.platform.drive.tenderdash.p2p.maxPacketMsgPayloadSize).to.equal(10240);
      expect(configs.local.platform.drive.tenderdash.p2p.maxPacketMsgPayloadSize).to.equal(1024);
      expect(configs.custom.platform.drive.tenderdash.p2p.maxPacketMsgPayloadSize).to.equal(4096);
    });

    it('should cap maxOutgoingConnections at maxConnections', () => {
      const configs = migrateP2p({
        above: p2pConfig('mainnet', { maxConnections: 20, maxOutgoingConnections: 30 }),
        equal: p2pConfig('mainnet', { maxConnections: 30, maxOutgoingConnections: 30 }),
        below: p2pConfig('mainnet', { maxConnections: 64, maxOutgoingConnections: 30 }),
      });

      expect(configs.above.platform.drive.tenderdash.p2p.maxOutgoingConnections).to.equal(20);
      expect(configs.equal.platform.drive.tenderdash.p2p.maxOutgoingConnections).to.equal(30);
      expect(configs.below.platform.drive.tenderdash.p2p.maxOutgoingConnections).to.equal(30);
    });
  });
});
