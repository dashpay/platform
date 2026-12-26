import StatusCommand from '../../../../src/commands/status/index.js';
import { OUTPUT_FORMATS } from '../../../../src/constants.js';
import { DockerStatusEnum } from '../../../../src/status/enums/dockerStatus.js';
import { ServiceStatusEnum } from '../../../../src/status/enums/serviceStatus.js';

describe('Status command', () => {
  let scope;
  let print;

  beforeEach(function it() {
    scope = {
      network: 'mainnet',
      core: { dockerStatus: DockerStatusEnum.running, serviceStatus: ServiceStatusEnum.up },
      masternode: { enabled: false },
      platform: { enabled: false, tenderdash: null, emergencySwitches: null },
    };
    print = this.sinon.stub(console, 'log');
  });

  /**
   * @param {string} title
   * @return {Promise<string>} the row of the plain output with this title
   */
  async function printRow(title) {
    await new StatusCommand().runWithDependencies(
      {},
      { format: OUTPUT_FORMATS.PLAIN },
      {},
      async () => scope,
      { getName: () => 'node' },
      { getProjectId: () => 'ab12' },
    );

    return print.firstCall.args[0].split('\n').find((row) => row.includes(title));
  }

  it('should show the status of a node with Platform disabled', async () => {
    expect(await printRow('Core Service Status')).to.include(ServiceStatusEnum.up);
    expect(await printRow('Platform Status')).to.include('n/a');
  });

  it('should avoid naming a Core-only patches node as its own blocker', async () => {
    scope.autoUpdate = { mode: 'patches', blocker: 'dashmate_ab12_node', packageOutcome: 'outside-policy' };
    expect(await printRow('Auto-update')).not.to.include('holds the package back');
    print.resetHistory();
    scope.autoUpdate.blocker = 'dashmate_cd34_node';
    expect(await printRow('Auto-update')).to.include('dashmate_cd34_node on this host');
  });

  it('should show the Drive status when Tenderdash is up', async () => {
    scope.platform = {
      enabled: true,
      tenderdash: { serviceStatus: ServiceStatusEnum.up },
      drive: { serviceStatus: ServiceStatusEnum.error },
      emergencySwitches: null,
    };

    expect(await printRow('Platform Status')).to.include(ServiceStatusEnum.error);
  });
});
