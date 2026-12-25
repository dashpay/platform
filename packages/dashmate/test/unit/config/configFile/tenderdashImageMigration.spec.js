import fs from 'fs';
import lodash from 'lodash';
import path from 'path';
import semver from 'semver';
import getBaseConfigFactory from '../../../../configs/defaults/getBaseConfigFactory.js';
import getLocalConfigFactory from '../../../../configs/defaults/getLocalConfigFactory.js';
import getMainnetConfigFactory from '../../../../configs/defaults/getMainnetConfigFactory.js';
import getConfigFileMigrationsFactory from '../../../../configs/getConfigFileMigrationsFactory.js';
import Config from '../../../../src/config/Config.js';
import InvalidOptionError from '../../../../src/config/errors/InvalidOptionError.js';
import getConfigFormatVersion from '../../../../src/config/configFile/getConfigFormatVersion.js';
import migrateConfigFileFactory from '../../../../src/config/configFile/migrateConfigFileFactory.js';
import { PACKAGE_ROOT_DIR } from '../../../../src/constants.js';
import { resolveServiceImages } from '../../../../src/update/images/resolve.js';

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

  it('should preserve explicit verification and migrate development modes', () => {
    for (const from of ['5.2.0-dev.6', '5.2.0-dev.8']) {
      for (const [mode, expected] of Object.entries({ patch: 'patches', minor: 'all', major: 'all', off: null })) {
        const options = {
          network: 'devnet',
          dashmate: { autoUpdate: { mode } },
          platform: { drive: { tenderdash: { docker: { allowUnverified: false } } } },
        };
        const { configs } = migrateConfigFile({ configs: { options }, configFormatVersion: from }, from, version);
        expect(configs.options.dashmate.autoUpdate.mode).to.equal(expected);
        expect(configs.options.platform.drive.tenderdash.docker.allowUnverified).to.equal(false);
      }
    }
  });

  it('should use the locked Tenderdash 3.0.0-dev.1 image for new configurations', async () => {
    const image = base.get('platform.drive.tenderdash.docker.image');
    expect(image).to.equal('dashpay/tenderdash:3.0.0-dev.1');
    const pins = await resolveServiceImages(base, {
      services: [{ name: 'drive_tenderdash', image }],
    });
    expect(pins.drive_tenderdash.authority).to.equal('lock');
    expect(pins.drive_tenderdash.version).to.equal('3.0.0-dev.1');
  });

  it('should produce a config format past the Tenderdash migration while the package is at dev.1', () => {
    expect(semver.gte(getConfigFormatVersion(getMigrations(), '5.1.0-dev.1'), '5.1.0-dev.2')).to.be.true();
  });

  for (const fromVersion of ['4.2.0-dev.1', '4.2.0-beta.3', '5.0.0-rc.3', '5.0.3', '5.1.0-dev.1', '5.1.0-rc.2']) {
    it(`should migrate pinned images from config format ${fromVersion}`, () => {
      const configFileData = {
        configFormatVersion: fromVersion,
        configs: {
          mainnet: { platform: { drive: { tenderdash: { docker: { image: 'dashpay/tenderdash:1.8' } } } } },
          testnet: { platform: { drive: { tenderdash: { docker: { image: 'dashpay/tenderdash:2.0.0-dev.2' } } } } },
          withoutPlatform: {},
          withoutDocker: { platform: { drive: { tenderdash: {} } } },
        },
      };

      const migrated = migrateConfigFile(configFileData, fromVersion, version);

      for (const name of ['mainnet', 'testnet']) {
        expect(migrated.configs[name].platform.drive.tenderdash.docker.image)
          .to.equal('dashpay/tenderdash:3.0.0-dev.1');
      }
      const dashmate = { autoUpdate: { mode: null } };
      expect(migrated.configs.withoutPlatform).to.deep.equal({ dashmate });
      expect(migrated.configs.withoutDocker).to.deep.equal({
        dashmate,
        platform: { drive: { tenderdash: {} } },
      });
      // Stamped with the format this build produces: the newest migration while it is ahead
      // of the package version, the package version once a release has passed it.
      expect(migrated.configFormatVersion)
        .to.equal(getConfigFormatVersion(getMigrations(), version));
      expect(migrateConfigFile(migrated, migrated.configFormatVersion, version)).to.equal(migrated);
    });
  }

  it('should clear only the Tenderdash exception when upgrading from 5.2.0-dev.6', async () => {
    const mainnet = getMainnetConfigFactory(null, getBaseConfig)().getStoredOptions();
    mainnet.core.docker.image = 'operator/dashd:custom';
    mainnet.platform.drive.tenderdash.docker.image = 'operator/tenderdash:custom';
    const configFile = {
      configFormatVersion: '5.2.0-dev.6',
      configs: { mainnet },
    };

    const migrated = migrateConfigFile(configFile, configFile.configFormatVersion, version);
    const options = migrated.configs.mainnet;
    const { docker } = options.platform.drive.tenderdash;
    expect(docker.image).to.equal('dashpay/tenderdash:3.0.0-dev.1');
    expect('allowUnverified' in docker).to.be.false();
    expect(options.core.docker.allowUnverified).to.be.true();

    const config = new Config('mainnet', options);
    expect(config.get('platform.drive.tenderdash.docker.allowUnverified')).to.be.false();
    const pins = await resolveServiceImages(config, {
      services: [{ name: 'drive_tenderdash', image: docker.image }],
    });
    expect(pins.drive_tenderdash.authority).to.equal('lock');
    expect(pins.drive_tenderdash.allowUnverifiedUnneeded ?? false).to.be.false();
  });

  it('should replace stock and custom images and clear exceptions when upgrading from 5.2.0-dev.7', () => {
    const configFile = {
      configFormatVersion: '5.2.0-dev.7',
      configs: {
        stock: { platform: { drive: { tenderdash: { docker: { image: 'dashpay/tenderdash:2.0' } } } } },
        custom: {
          platform: {
            drive: {
              tenderdash: { docker: { image: 'operator/tenderdash:custom', allowUnverified: true } },
            },
          },
        },
      },
    };

    const migrated = migrateConfigFile(configFile, configFile.configFormatVersion, version);
    for (const options of Object.values(migrated.configs)) {
      const { docker } = options.platform.drive.tenderdash;
      expect(docker.image).to.equal('dashpay/tenderdash:3.0.0-dev.1');
      expect('allowUnverified' in docker).to.be.false();
    }
    expect(migrated.configFormatVersion).to.equal(getConfigFormatVersion(getMigrations(), version));
  });

  describe('image notices', () => {
    const image = 'dashpay/tenderdash:3.0.0-dev.1';

    function migrateAndCaptureNotices(sandbox, fromVersion, images) {
      const options = getMainnetConfigFactory(null, getBaseConfig)().getStoredOptions();
      Object.entries({ core: 'dashpay/dashd:24', ...images })
        .forEach(([service, serviceImage]) => lodash.set(options, `${service}.docker.image`, serviceImage));
      const stderr = sandbox.stub(process.stderr, 'write');
      let migrated;
      try {
        migrated = migrateConfigFile(
          { configFormatVersion: fromVersion, configs: { mainnet: options } },
          fromVersion,
          version,
        );
      } finally {
        stderr.restore();
      }

      return {
        docker: migrated.configs.mainnet.platform.drive.tenderdash.docker,
        notices: stderr.args.map(([text]) => text).join(''),
      };
    }

    for (const [fromVersion, stockImage] of [
      ['4.1.0', 'dashpay/tenderdash:1.6.0'],
      ['5.0.3', 'dashpay/tenderdash:1.8'],
      ['5.1.0-dev.1', 'dashpay/tenderdash:2.0.0-dev.2'],
      ['5.1.0-rc.2', 'dashpay/tenderdash:2.0.0-dev.3'],
      ['5.1.2', 'dashpay/tenderdash:2.0'],
      ['5.1.3', 'dashpay/tenderdash:2.1'],
      ['5.2.0-dev.7', image],
    ]) {
      it(`should print nothing for the stock images of config format ${fromVersion}`, function it() {
        const { docker, notices } = migrateAndCaptureNotices(this.sinon, fromVersion, {
          'platform.drive.tenderdash': stockImage,
        });

        expect(docker.image).to.equal(image);
        expect(notices).to.equal('');
      });
    }

    for (const fromVersion of ['4.1.0', '5.0.3', '5.1.0-rc.2', '5.1.3', '5.2.0-dev.7']) {
      it(`should say a custom Tenderdash image of config format ${fromVersion} was replaced, by what and why`, function it() {
        const { docker, notices } = migrateAndCaptureNotices(this.sinon, fromVersion, {
          'platform.drive.tenderdash': 'operator/tenderdash:custom',
        });

        expect(docker.image).to.equal(image);
        expect(notices).to.include(
          `Replaced custom Tenderdash image on mainnet: 'operator/tenderdash:custom' is now '${image}'`,
        );
        expect(notices).to.include('Drive 5.2 needs Tenderdash 3');
        expect(notices).to.not.include('Preserved');
      });
    }

    it('should name only the custom images it preserved', function it() {
      const { notices } = migrateAndCaptureNotices(this.sinon, '5.1.3', {
        core: 'operator/dashd:custom',
        'platform.drive.abci': 'operator/drive:custom',
        'platform.drive.tenderdash': 'operator/tenderdash:custom',
      });

      expect(notices).to.include(
        'Preserved custom images with allowUnverified on mainnet: core, platform.drive.abci\n',
      );
    });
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
