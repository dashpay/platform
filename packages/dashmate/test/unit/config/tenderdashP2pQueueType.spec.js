import fs from 'fs';
import path from 'path';
import { expect } from 'chai';
import HomeDir from '../../../src/config/HomeDir.js';
import getBaseConfigFactory from '../../../configs/defaults/getBaseConfigFactory.js';
import getConfigFileMigrationsFactory from '../../../configs/getConfigFileMigrationsFactory.js';
import InvalidOptionError from '../../../src/config/errors/InvalidOptionError.js';
import migrateConfigFileFactory from '../../../src/config/configFile/migrateConfigFileFactory.js';
import renderTemplateFactory from '../../../src/templates/renderTemplateFactory.js';
import renderServiceTemplatesFactory from '../../../src/templates/renderServiceTemplatesFactory.js';
import { PACKAGE_ROOT_DIR } from '../../../src/constants.js';

const QUEUE_TYPE_PATH = 'platform.drive.tenderdash.p2p.queueType';

const createConfig = () => getBaseConfigFactory(HomeDir.createTemp())();

describe('Tenderdash p2p queue type', () => {
  it('should default to simple-priority', () => {
    expect(createConfig().get(QUEUE_TYPE_PATH)).to.equal('simple-priority');
  });

  // The queue types Tenderdash 1.8 accepts (internal/p2p/router.go).
  for (const queueType of ['fifo', 'priority', 'simple-priority']) {
    it(`should accept and render ${queueType}`, () => {
      const config = createConfig();
      config.set(QUEUE_TYPE_PATH, queueType);

      const renderServiceTemplates = renderServiceTemplatesFactory(renderTemplateFactory());
      const tenderdashConfig = renderServiceTemplates(config)['platform/drive/tenderdash/config.toml'];

      expect(tenderdashConfig).to.match(new RegExp(`^queue-type = "${queueType}"$`, 'm'));
    });
  }

  for (const queueType of ['', 'lifo', 'Priority', null]) {
    it(`should refuse ${JSON.stringify(queueType)}`, () => {
      expect(() => createConfig().set(QUEUE_TYPE_PATH, queueType)).to.throw(InvalidOptionError);
    });
  }

  it('should set simple-priority on every existing config when migrating', () => {
    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));
    const base = getBaseConfigFactory()();
    const defaults = new Map(['base', 'mainnet', 'testnet'].map((name) => [name, base]));
    const migrateConfigFile = migrateConfigFileFactory(
      getConfigFileMigrationsFactory(null, defaults),
    );

    const fromVersion = '5.1.1';
    const migrated = migrateConfigFile({
      configFormatVersion: fromVersion,
      configs: {
        mainnet: { platform: { drive: { tenderdash: { p2p: { port: 26656 } } } } },
        local_1: { platform: { drive: { tenderdash: { p2p: { port: 46656 } } } } },
        withoutPlatform: {},
      },
    }, fromVersion, version);

    expect(migrated.configs.mainnet.platform.drive.tenderdash.p2p)
      .to.deep.equal({ port: 26656, queueType: 'simple-priority' });
    expect(migrated.configs.local_1.platform.drive.tenderdash.p2p)
      .to.deep.equal({ port: 46656, queueType: 'simple-priority' });
    expect(migrated.configs.withoutPlatform).to.deep.equal({});
  });
});
