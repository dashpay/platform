import { execFileSync } from 'child_process';
import fs from 'fs';
import path from 'path';
import { expect } from 'chai';
import yaml from 'js-yaml';
import {
  CONSENSUS_ENGINE_EMBEDDED,
  CONSENSUS_ENGINE_TENDERDASH,
  EMBEDDED_CONSENSUS_DOCKER_BUILD_TARGET,
  EMBEDDED_CONSENSUS_DOCKER_IMAGE,
  NETWORK_DEVNET,
  NETWORK_LOCAL,
  PACKAGE_ROOT_DIR,
} from '../../../src/constants.js';
import HomeDir from '../../../src/config/HomeDir.js';
import Config from '../../../src/config/Config.js';
import ConfigFile from '../../../src/config/configFile/ConfigFile.js';
import migrateConfigFileFactory from '../../../src/config/configFile/migrateConfigFileFactory.js';
import InvalidOptionError from '../../../src/config/errors/InvalidOptionError.js';
import getBaseConfigFactory from '../../../configs/defaults/getBaseConfigFactory.js';
import getLocalConfigFactory from '../../../configs/defaults/getLocalConfigFactory.js';
import getTestnetConfigFactory from '../../../configs/defaults/getTestnetConfigFactory.js';
import getMainnetConfigFactory from '../../../configs/defaults/getMainnetConfigFactory.js';
import getConfigFileMigrationsFactory from '../../../configs/getConfigFileMigrationsFactory.js';
import generateEnvsFactory from '../../../src/config/generateEnvsFactory.js';
import getConfigProfilesFactory from '../../../src/config/getConfigProfilesFactory.js';
import getServiceListFactory from '../../../src/docker/getServiceListFactory.js';
import selectPlatformServices from '../../../src/docker/selectPlatformServices.js';
import renderTemplateFactory from '../../../src/templates/renderTemplateFactory.js';
import renderServiceTemplatesFactory from '../../../src/templates/renderServiceTemplatesFactory.js';
import writeServiceConfigsFactory from '../../../src/templates/writeServiceConfigsFactory.js';

describe('embedded consensus engine configuration and compose wiring', () => {
  let homeDir;
  let getBaseConfig;
  let getLocalConfig;
  let getTestnetConfig;
  let getMainnetConfig;
  let getConfigProfiles;
  let generateEnvs;
  let getServiceList;
  let renderServiceTemplates;
  let writeServiceConfigs;

  beforeEach(() => {
    homeDir = HomeDir.createTemp();
    getBaseConfig = getBaseConfigFactory(homeDir);
    getLocalConfig = getLocalConfigFactory(getBaseConfig);
    getTestnetConfig = getTestnetConfigFactory(homeDir, getBaseConfig);
    getMainnetConfig = getMainnetConfigFactory(homeDir, getBaseConfig);

    const configFile = new ConfigFile([getBaseConfig()], '5.2.0-dev.11', 'abcdef12', 'base', null);
    getConfigProfiles = getConfigProfilesFactory();
    generateEnvs = generateEnvsFactory(configFile, homeDir, getConfigProfiles);
    getServiceList = getServiceListFactory(generateEnvs, getConfigProfiles);
    renderServiceTemplates = renderServiceTemplatesFactory(renderTemplateFactory());
    writeServiceConfigs = writeServiceConfigsFactory(homeDir);
  });

  afterEach(() => {
    homeDir.remove();
  });

  it('should default platform.drive.tenderdash.engine to tenderdash across all presets', () => {
    for (const config of [getBaseConfig(), getLocalConfig(), getTestnetConfig(), getMainnetConfig()]) {
      expect(config.get('platform.drive.tenderdash.engine'), config.getName())
        .to.equal(CONSENSUS_ENGINE_TENDERDASH);
    }
  });

  it('should accept tenderdash and embedded and reject invalid engine values', () => {
    const config = getLocalConfig();

    config.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_EMBEDDED);
    expect(config.get('platform.drive.tenderdash.engine')).to.equal(CONSENSUS_ENGINE_EMBEDDED);

    config.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_TENDERDASH);
    expect(config.get('platform.drive.tenderdash.engine')).to.equal(CONSENSUS_ENGINE_TENDERDASH);

    expect(() => config.set('platform.drive.tenderdash.engine', 'invalid'))
      .to.throw(InvalidOptionError);
  });

  it('should leave default COMPOSE_FILE, COMPOSE_PROFILES, images, and rendered templates unchanged', () => {
    const config = getLocalConfig();
    const envs = generateEnvs(config);
    const composeFiles = envs.COMPOSE_FILE.split(':');

    expect(composeFiles).to.not.include('docker-compose.embedded_consensus.yml');
    expect(composeFiles).to.not.include('docker-compose.build.drive_embedded.yml');
    expect(envs.COMPOSE_PROFILES).to.equal('core,platform,platform-dapi-rs');
    expect(envs).to.not.have.property('PLATFORM_DRIVE_TENDERDASH_COMPOSE_PROFILE');
    expect(envs).to.not.have.property('PLATFORM_DAPI_RS_DAPI_DEPENDS_ON');
    expect(envs.PLATFORM_DRIVE_ABCI_DOCKER_IMAGE).to.equal(config.get('platform.drive.abci.docker.image'));
    expect(envs.PLATFORM_DRIVE_ABCI_DOCKER_BUILD_TARGET).to.equal('drive-abci');

    const serviceNames = getServiceList(config).map(({ name }) => name);
    expect(serviceNames).to.include.members(['core', 'drive_abci', 'drive_tenderdash', 'rs_dapi', 'gateway']);

    const rendered = renderServiceTemplates(config);
    expect(rendered['dynamic-compose.yml']).to.not.include('drive_abci:');
    expect(rendered['dynamic-compose.yml']).to.not.include('--new-chain');
  });

  it('should wire embedded compose overlay, disable drive_tenderdash, and re-point rs_dapi dependency', () => {
    const config = getLocalConfig();
    config.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_EMBEDDED);

    const envs = generateEnvs(config);
    const composeFiles = envs.COMPOSE_FILE.split(':');

    expect(composeFiles).to.include('docker-compose.embedded_consensus.yml');
    expect(composeFiles).to.not.include('docker-compose.build.drive_abci.yml');
    expect(envs.PLATFORM_DRIVE_TENDERDASH_COMPOSE_PROFILE).to.equal('platform-tenderdash');
    expect(envs.PLATFORM_DAPI_RS_DAPI_DEPENDS_ON).to.equal('drive_abci');
    expect(envs.PLATFORM_DRIVE_ABCI_DOCKER_IMAGE).to.equal(EMBEDDED_CONSENSUS_DOCKER_IMAGE);
    expect(envs.PLATFORM_DRIVE_EMBEDDED_DOCKER_BUILD_TARGET)
      .to.equal(EMBEDDED_CONSENSUS_DOCKER_BUILD_TARGET);

    const activeServices = getServiceList(config);
    const activeNames = activeServices.map(({ name }) => name);
    expect(activeNames).to.include.members(['core', 'drive_abci', 'rs_dapi', 'gateway']);
    expect(activeNames).to.not.include('drive_tenderdash');

    const driveService = activeServices.find(({ name }) => name === 'drive_abci');
    expect(driveService.title).to.equal('Drive (Embedded Consensus)');
    expect(driveService.image).to.equal(EMBEDDED_CONSENSUS_DOCKER_IMAGE);

    // Platform reset still discovers drive_tenderdash via allProfiles so any leftover
    // container from an earlier Tenderdash run is stopped and removed.
    const platformSelection = selectPlatformServices(getServiceList, config);
    expect(platformSelection.serviceNames).to.include.members(['drive_abci', 'drive_tenderdash', 'rs_dapi', 'gateway']);
    expect(platformSelection.profiles).to.include('platform-tenderdash');
  });

  it('should use the embedded build compose file and platform-consensus-drive target when build is enabled', () => {
    const config = getLocalConfig();
    config.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_EMBEDDED);
    config.set('platform.drive.abci.docker.build.enabled', true);

    const envs = generateEnvs(config);
    const composeFiles = envs.COMPOSE_FILE.split(':');

    expect(composeFiles).to.include('docker-compose.embedded_consensus.yml');
    expect(composeFiles).to.include('docker-compose.build.drive_embedded.yml');
    expect(composeFiles).to.not.include('docker-compose.build.drive_abci.yml');
    expect(envs.PLATFORM_DRIVE_EMBEDDED_DOCKER_BUILD_TARGET)
      .to.equal(EMBEDDED_CONSENSUS_DOCKER_BUILD_TARGET);

    const driveService = getServiceList(config).find(({ name }) => name === 'drive_abci');
    expect(driveService.isBuiltLocally).to.be.true();
    expect(driveService.image).to.equal(EMBEDDED_CONSENSUS_DOCKER_IMAGE);
  });

  it('should preserve custom operator image and custom build target in embedded mode', () => {
    const config = getLocalConfig();
    config.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_EMBEDDED);
    config.set('platform.drive.abci.docker.image', 'registry.example.com/platform-consensus-drive:test');
    config.set('platform.drive.abci.docker.build.target', 'custom-embedded-target');

    const envs = generateEnvs(config);
    expect(envs.PLATFORM_DRIVE_ABCI_DOCKER_IMAGE)
      .to.equal('registry.example.com/platform-consensus-drive:test');
    expect(envs.PLATFORM_DRIVE_EMBEDDED_DOCKER_BUILD_TARGET).to.equal('custom-embedded-target');
  });

  it('should configure drive_tenderdash alias, ports, and volume on drive_abci in embedded overlay', () => {
    const overlay = yaml.load(
      fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'docker-compose.embedded_consensus.yml'), 'utf8'),
    );

    expect(overlay.services.drive_abci.networks.default.aliases).to.deep.equal(['drive_tenderdash']);
    expect(overlay.services.drive_abci.volumes).to.include('drive_tenderdash:/tenderdash');
    expect(overlay.services.drive_abci.ports).to.have.length(3);
    expect(overlay.services.drive_abci.command).to.deep.equal(['node', '--home', '/tenderdash', '--import']);
  });

  it('should let the engine of a new network start its chain', () => {
    const config = getLocalConfig();
    config.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_EMBEDDED);
    config.set('platform.drive.tenderdash.mode', 'validator');

    // Compose takes a service's command from the last file that has one
    const command = generateEnvs(config).COMPOSE_FILE.split(':')
      .map((file) => (file.endsWith('dynamic-compose.yml')
        ? renderServiceTemplates(config)['dynamic-compose.yml']
        : fs.readFileSync(path.join(PACKAGE_ROOT_DIR, file), 'utf8')))
      .map((text) => yaml.load(text).services?.drive_abci?.command)
      .filter(Boolean)
      .at(-1);

    expect(command).to.include('--new-chain');
  });

  it('should take the image that was prepared for the engine', () => {
    const config = getLocalConfig();
    config.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_EMBEDDED);

    const drive = getServiceList(config).find(({ name }) => name === 'drive_abci');
    expect(drive.isBuiltLocally).to.be.true();
    expect(drive.localBuildImage).to.equal(EMBEDDED_CONSENSUS_DOCKER_IMAGE);

    const envs = generateEnvs(config, { drive_abci: { displayRef: 'example.com/drive@sha256:1' } });
    expect(envs.PLATFORM_DRIVE_ABCI_DOCKER_IMAGE).to.equal('example.com/drive@sha256:1');
  });

  it('should emit --new-chain in dynamic-compose.yml only for embedded local and devnet validators', () => {
    for (const network of [NETWORK_LOCAL, NETWORK_DEVNET]) {
      const validator = getLocalConfig();
      validator.set('network', network);
      validator.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_EMBEDDED);
      validator.set('platform.drive.tenderdash.mode', 'validator');

      const parsed = yaml.load(renderServiceTemplates(validator)['dynamic-compose.yml']);
      expect(parsed.services.drive_abci.command, network).to.deep.equal([
        'node', '--home', '/tenderdash', '--import', '--new-chain',
      ]);

      const fullNode = getLocalConfig();
      fullNode.set('network', network);
      fullNode.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_EMBEDDED);
      fullNode.set('platform.drive.tenderdash.mode', 'full');

      const fullParsed = yaml.load(renderServiceTemplates(fullNode)['dynamic-compose.yml']);
      expect(fullParsed.services.drive_abci, `${network} full`).to.be.undefined();
    }

    const testnetFull = getTestnetConfig();
    testnetFull.set('core.masternode.enable', false);
    testnetFull.set('platform.drive.tenderdash.mode', 'full');
    testnetFull.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_EMBEDDED);

    const testnetParsed = yaml.load(renderServiceTemplates(testnetFull)['dynamic-compose.yml']);
    expect(testnetParsed.services.drive_abci).to.be.undefined();
  });

  it('should produce a valid resolved docker compose model for both default and embedded modes', function it() {
    this.timeout(30000);

    let hasDockerCompose = false;
    try {
      execFileSync('docker', ['compose', 'version'], { stdio: 'ignore' });
      hasDockerCompose = true;
    } catch {
      hasDockerCompose = false;
    }

    if (!hasDockerCompose) {
      this.skip();
    }

    const defaultConfig = getLocalConfig();
    writeServiceConfigs(defaultConfig.getName(), renderServiceTemplates(defaultConfig));
    const defaultResolved = JSON.parse(execFileSync(
      'docker',
      ['compose', 'config', '--format', 'json'],
      {
        cwd: PACKAGE_ROOT_DIR,
        env: { ...process.env, ...generateEnvs(defaultConfig) },
        encoding: 'utf8',
      },
    ));

    expect(Object.keys(defaultResolved.services)).to.include.members(['drive_abci', 'drive_tenderdash', 'rs_dapi']);
    expect(Object.keys(defaultResolved.services.rs_dapi.depends_on)).to.deep.equal(['drive_tenderdash']);
    expect(defaultResolved.services.drive_abci.networks?.default?.aliases).to.be.undefined();

    const embeddedConfig = getLocalConfig();
    embeddedConfig.set('platform.drive.tenderdash.engine', CONSENSUS_ENGINE_EMBEDDED);
    writeServiceConfigs(embeddedConfig.getName(), renderServiceTemplates(embeddedConfig));
    const embeddedResolved = JSON.parse(execFileSync(
      'docker',
      ['compose', 'config', '--format', 'json'],
      {
        cwd: PACKAGE_ROOT_DIR,
        env: { ...process.env, ...generateEnvs(embeddedConfig) },
        encoding: 'utf8',
      },
    ));

    expect(Object.keys(embeddedResolved.services)).to.include.members(['drive_abci', 'rs_dapi']);
    expect(Object.keys(embeddedResolved.services)).to.not.include('drive_tenderdash');
    expect(Object.keys(embeddedResolved.services.rs_dapi.depends_on)).to.deep.equal(['drive_abci']);
    expect(embeddedResolved.services.drive_abci.networks.default.aliases).to.deep.equal(['drive_tenderdash']);
    expect(embeddedResolved.services.drive_abci.image).to.equal(EMBEDDED_CONSENSUS_DOCKER_IMAGE);
  });

  it('should migrate 5.2.0-dev.10 configs to default engine tenderdash while preserving embedded', () => {
    const defaults = new Map([
      ['base', getBaseConfig()],
      ['local', getLocalConfig()],
      ['testnet', getTestnetConfig()],
      ['mainnet', getMainnetConfig()],
    ]);
    const migrateConfigFile = migrateConfigFileFactory(
      getConfigFileMigrationsFactory(homeDir, defaults),
    );
    const configs = Object.fromEntries(
      [...defaults].map(([name, config]) => [name, config.getStoredOptions()]),
    );
    delete configs.testnet.platform.drive.tenderdash.engine;
    delete configs.mainnet.platform.drive.tenderdash.engine;
    configs.local.platform.drive.tenderdash.engine = CONSENSUS_ENGINE_EMBEDDED;

    const migrated = migrateConfigFile({ configs }, '5.2.0-dev.10', '5.2.0-dev.11');

    expect(migrated.configFormatVersion).to.equal('5.2.0-dev.11');
    expect(migrated.configs.testnet.platform.drive.tenderdash.engine)
      .to.equal(CONSENSUS_ENGINE_TENDERDASH);
    expect(migrated.configs.mainnet.platform.drive.tenderdash.engine)
      .to.equal(CONSENSUS_ENGINE_TENDERDASH);
    expect(migrated.configs.local.platform.drive.tenderdash.engine)
      .to.equal(CONSENSUS_ENGINE_EMBEDDED);

    for (const [name, options] of Object.entries(migrated.configs)) {
      expect(() => new Config(name, options), name).to.not.throw();
    }
  });
});
