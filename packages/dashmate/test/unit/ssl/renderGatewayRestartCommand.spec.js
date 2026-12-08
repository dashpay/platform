import getBaseConfigFactory from '../../../configs/defaults/getBaseConfigFactory.js';
import renderGatewayRestartCommand, {
  renderGatewayStartCommand,
  renderNodeRestartCommand,
} from '../../../src/ssl/renderGatewayRestartCommand.js';
import { NODE_STATE } from '../../../src/ssl/readNodeState.js';

describe('renderGatewayRestartCommand', () => {
  let config;

  beforeEach(() => {
    config = getBaseConfigFactory()();
  });

  it('should restart Platform alone', () => {
    expect(renderGatewayRestartCommand(config)).to.equal('dashmate restart --config base --platform');
  });

  // stop --platform stops Core too when the quorum list is enabled, without
  // the DKG check a masternode gets before Core stops, and starting Platform
  // alone then fails. A whole-node restart keeps that check.
  it('should restart the whole node when the quorum list is enabled', () => {
    config.set('platform.quorumList.enabled', true);

    expect(renderGatewayRestartCommand(config)).to.equal('dashmate restart --config base');
  });
});

describe('renderGatewayStartCommand', () => {
  let config;

  beforeEach(() => {
    config = getBaseConfigFactory()();
  });

  // Nothing of Platform runs, so `restart --platform` would find nothing to
  // stop and refuse: Platform is started alone.
  it('should start Platform alone when none of it runs', () => {
    expect(renderGatewayStartCommand(config, NODE_STATE.PLATFORM_STOPPED))
      .to.equal('dashmate start --config base --platform');
  });

  // The quorum list depends on Core but has a Platform profile of its own, so
  // starting Platform alone hands Compose a project whose quorum list depends
  // on a service it does not include, and Compose refuses it.
  it('should restart the whole node when Platform is stopped and the quorum list is enabled', () => {
    config.set('platform.quorumList.enabled', true);

    expect(renderGatewayStartCommand(config, NODE_STATE.PLATFORM_STOPPED))
      .to.equal('dashmate restart --config base');
  });

  it('should restart the gateway when other Platform services run', () => {
    expect(renderGatewayStartCommand(config, NODE_STATE.GATEWAY_STOPPED))
      .to.equal(renderGatewayRestartCommand(config));
  });

  [NODE_STATE.RUNNING, NODE_STATE.STOPPED, null].forEach((nodeState) => {
    it(`should give no command for ${nodeState}`, () => {
      expect(renderGatewayStartCommand(config, nodeState)).to.equal(null);
      expect(renderGatewayStartCommand(config, nodeState, { isHelperOutdated: true })).to.equal(null);
    });
  });

  // The helper belongs to no Compose profile, so starting or restarting
  // Platform alone recreates it on this dashmate while Core keeps the image an
  // earlier one started it with. With the helper still on an earlier
  // dashmate, the whole node is restarted instead.
  [NODE_STATE.PLATFORM_STOPPED, NODE_STATE.GATEWAY_STOPPED].forEach((nodeState) => {
    it(`should restart the whole node for ${nodeState} when the helper runs an earlier dashmate`, () => {
      config.set('core.masternode.enable', false);

      expect(renderGatewayStartCommand(config, nodeState, { isHelperOutdated: true }))
        .to.equal('dashmate restart --config base');
    });
  });
});

describe('renderNodeRestartCommand', () => {
  let config;

  beforeEach(() => {
    config = getBaseConfigFactory()();
  });

  it('should restart the whole node', () => {
    config.set('core.masternode.enable', false);

    expect(renderNodeRestartCommand(config)).to.equal('dashmate restart --config base');
  });

  // Without --safe the stop refuses inside a DKG window.
  it('should wait for a DKG-safe window on a masternode', () => {
    config.set('core.masternode.enable', true);

    expect(renderNodeRestartCommand(config)).to.equal('dashmate restart --config base --safe');
  });
});
