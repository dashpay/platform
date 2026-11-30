import getServiceListFactory from '../../../src/docker/getServiceListFactory.js';
import getConfigMock from '../../../src/test/mock/getConfigMock.js';
import { DASHMATE_HELPER_DOCKER_IMAGE } from '../../../src/constants.js';
import HomeDir from '../../../src/config/HomeDir.js';
import ConfigFile from '../../../src/config/configFile/ConfigFile.js';
import getBaseConfigFactory from '../../../configs/defaults/getBaseConfigFactory.js';
import getMainnetConfigFactory from '../../../configs/defaults/getMainnetConfigFactory.js';
import generateEnvsFactory from '../../../src/config/generateEnvsFactory.js';
import getConfigProfilesFactory from '../../../src/config/getConfigProfilesFactory.js';

describe('getServiceList', () => {
  let config;
  let getConfigProfiles;

  const images = {
    CORE_DOCKER_IMAGE: 'dashpay/dashd:23',
    PLATFORM_DRIVE_ABCI_DOCKER_IMAGE: 'dashpay/drive:4',
    PLATFORM_DAPI_RS_DAPI_DOCKER_IMAGE: 'dashpay/rs-dapi:4',
  };

  /**
   * @param {string[]} buildComposeFiles
   * @param {Object} sinon
   * @return {getServiceList}
   */
  function createGetServiceList(buildComposeFiles, sinon) {
    const generateEnvs = sinon.stub().returns({
      COMPOSE_FILE: ['docker-compose.yml', ...buildComposeFiles].join(':'),
      ...images,
    });

    return getServiceListFactory(generateEnvs, getConfigProfiles);
  }

  beforeEach(function it() {
    config = getConfigMock(this.sinon);

    getConfigProfiles = this.sinon.stub().returns(['core', 'platform', 'platform-dapi-rs']);
  });

  it('should not mark any service as built locally by default', function it() {
    const services = createGetServiceList([], this.sinon)(config);

    expect(services).to.have.length.greaterThan(0);
    expect(services.every((service) => service.isBuiltLocally === false)).to.be.true();

    const core = services.find((service) => service.name === 'core');

    expect(core.image).to.equal('dashpay/dashd:23');
  });

  it('should mark Drive as built locally when it is built from sources', function it() {
    const services = createGetServiceList(
      ['docker-compose.build.drive_abci.yml'],
      this.sinon,
    )(config);

    const driveAbci = services.find((service) => service.name === 'drive_abci');
    const core = services.find((service) => service.name === 'core');

    // The build compose file replaces the registry image with a locally built one
    expect(driveAbci.image).to.equal('drive:local');
    expect(driveAbci.isBuiltLocally).to.be.true();

    expect(core.isBuiltLocally).to.be.false();
  });

  it('should mark DAPI as built locally when it is built from sources', function it() {
    const services = createGetServiceList(
      ['docker-compose.build.rs-dapi.yml'],
      this.sinon,
    )(config);

    const rsDapi = services.find((service) => service.name === 'rs_dapi');

    expect(rsDapi.image).to.equal('rs-dapi:local');
    expect(rsDapi.isBuiltLocally).to.be.true();
  });

  it('should mark the helper as built locally while still reporting its released image', function it() {
    const services = createGetServiceList(
      ['docker-compose.build.dashmate_helper.yml'],
      this.sinon,
    )(config);

    const helper = services.find((service) => service.name === 'dashmate_helper');

    expect(helper.isBuiltLocally).to.be.true();

    // The helper is always reported with its released image, while compose runs
    // the locally built `dashmate-helper:local`. Nothing pulls the reported
    // image because the service is built, so the two never disagree in practice
    expect(helper.image).to.equal(DASHMATE_HELPER_DOCKER_IMAGE);
  });

  it('should mark every service built from sources when all builds are enabled', function it() {
    const services = createGetServiceList(
      [
        'docker-compose.build.dashmate_helper.yml',
        'docker-compose.build.drive_abci.yml',
        'docker-compose.build.rs-dapi.yml',
      ],
      this.sinon,
    )(config);

    const builtServices = services
      .filter((service) => service.isBuiltLocally)
      .map((service) => service.name);

    expect(builtServices).to.have.members(['dashmate_helper', 'drive_abci', 'rs_dapi']);

    const core = services.find((service) => service.name === 'core');

    expect(core.isBuiltLocally).to.be.false();
  });
});

describe('getServiceListFactory', () => {
  let homeDir;
  let config;
  let getServiceList;

  beforeEach(() => {
    homeDir = HomeDir.createTemp();

    const getBaseConfig = getBaseConfigFactory(homeDir);
    const getMainnetConfig = getMainnetConfigFactory(homeDir, getBaseConfig);

    // Mainnet's defaults have Platform disabled.
    config = getMainnetConfig();
    config.set('platform.gateway.rateLimiter.enabled', true);
    config.set('platform.gateway.rateLimiter.metrics.enabled', true);

    const configFile = new ConfigFile([getBaseConfig(), config], '4.1.0', 'abcdef12', 'mainnet', null);
    const getConfigProfiles = getConfigProfilesFactory();
    const generateEnvs = generateEnvsFactory(configFile, homeDir, getConfigProfiles);

    getServiceList = getServiceListFactory(generateEnvs, getConfigProfiles);
  });

  afterEach(() => {
    homeDir.remove();
  });

  // The exporter only serves the gateway's rate limiter. On a node without
  // Platform it has nothing to export and must not be started, pulled or
  // reported, and Platform-wide operations find Platform services by profile.
  it('should not list the rate limiter metrics exporter when Platform is disabled', () => {
    const serviceNames = getServiceList(config).map(({ name }) => name);

    expect(serviceNames).to.include('core');
    expect(serviceNames).to.not.include('gateway_rate_limiter_metrics');
  });

  it('should list the rate limiter metrics exporter as a Platform service', () => {
    config.set('platform.enable', true);

    const exporter = getServiceList(config)
      .find(({ name }) => name === 'gateway_rate_limiter_metrics');

    expect(exporter.profiles).to.deep.equal(['platform']);
  });

  // A Platform reset on a node with Platform disabled still has to reach the
  // Platform services the node ran before.
  it('should list services of profiles the config does not enable when asked to', () => {
    const serviceNames = getServiceList(config, { allProfiles: true }).map(({ name }) => name);

    expect(serviceNames).to.include.members(['core', 'drive_abci', 'drive_tenderdash', 'quorum_list', 'gateway_rate_limiter_metrics']);
  });
});
