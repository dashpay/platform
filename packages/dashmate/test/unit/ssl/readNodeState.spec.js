import getBaseConfigFactory from '../../../configs/defaults/getBaseConfigFactory.js';
import getConfigProfilesFactory from '../../../src/config/getConfigProfilesFactory.js';
import readNodeState, { NODE_STATE } from '../../../src/ssl/readNodeState.js';

describe('readNodeState', () => {
  let config;
  let dockerCompose;
  let running;

  /**
   * Answer the way DockerCompose#isNodeRunning does, from a set of running
   * services: by name, by the profiles a service belongs to, or any at all.
   */
  const PROFILES = {
    core: ['core'],
    dashmate_helper: [],
    drive_abci: ['platform'],
    drive_tenderdash: ['platform'],
    rs_dapi: ['platform-dapi-rs'],
    gateway: ['platform'],
  };

  beforeEach(function beforeEach() {
    config = getBaseConfigFactory()();
    config.set('platform.enable', true);

    running = new Set();

    dockerCompose = {
      isNodeRunning: this.sinon.stub().callsFake(async (_, options = {}) => {
        if (options.serviceNames) {
          return options.serviceNames.some((name) => running.has(name));
        }

        if (options.profiles?.length > 0) {
          return [...running].some((name) => (PROFILES[name] ?? [])
            .some((profile) => options.profiles.includes(profile)));
        }

        return running.size > 0;
      }),
      // Compose before 2.15 fails `ps <service>` for a service with no
      // container, so the gateway is never asked about by name this way.
      isServiceRunning: this.sinon.stub().rejects(new Error('must not be used')),
    };
  });

  const read = () => readNodeState(config, {
    dockerCompose,
    getConfigProfiles: getConfigProfilesFactory(),
  });

  it('should report a running gateway as running', async () => {
    running = new Set(['core', 'dashmate_helper', 'drive_abci', 'gateway']);

    expect(await read()).to.equal(NODE_STATE.RUNNING);
    expect(dockerCompose.isServiceRunning).to.not.have.been.called();
  });

  it('should report a node with nothing running as stopped', async () => {
    expect(await read()).to.equal(NODE_STATE.STOPPED);
  });

  // After `dashmate stop --platform`: `restart --platform` refuses here, since
  // nothing of Platform is running to stop, so the state has to be told apart
  // from a gateway that is down beside the rest of Platform.
  it('should tell Platform stopped beside a running Core apart', async () => {
    running = new Set(['core', 'dashmate_helper']);

    expect(await read()).to.equal(NODE_STATE.PLATFORM_STOPPED);
  });

  it('should report a gateway stopped beside running Platform services', async () => {
    running = new Set(['core', 'dashmate_helper', 'drive_abci', 'rs_dapi']);

    expect(await read()).to.equal(NODE_STATE.GATEWAY_STOPPED);
  });

  // Neither `start` (something runs) nor `restart --platform` (Platform cannot
  // start without Core) works here, so no state is claimed that would lead to
  // either.
  it('should claim nothing when Core is down while something else runs', async () => {
    running = new Set(['dashmate_helper']);

    expect(await read()).to.equal(null);
  });

  // Without Platform there is no Platform profile to ask about, and an empty
  // profile list asks about every service - Core included - so a running Core
  // would read as Platform running beside a stopped gateway.
  it('should claim nothing for a node without Platform', async () => {
    config.set('platform.enable', false);
    running = new Set(['core', 'dashmate_helper']);

    expect(await read()).to.equal(null);
  });

  it('should claim nothing when Docker cannot be asked', async function it() {
    dockerCompose.isNodeRunning = this.sinon.stub().rejects(new Error('permission denied'));

    expect(await read()).to.equal(null);
  });
});
