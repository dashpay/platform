import CoreStatusCommand from '../../../../src/commands/status/core.js';
import { OUTPUT_FORMATS } from '../../../../src/constants.js';

describe('Core status command', () => {
  let scope;
  let print;

  beforeEach(function it() {
    scope = { network: 'testnet', version: '23.0.0', latestVersion: '23.1.0' };
    print = this.sinon.stub(console, 'log');
  });

  /**
   * @return {Promise<string>} the "Latest version" row of the plain output
   */
  async function printLatestVersion() {
    await new CoreStatusCommand().runWithDependencies(
      {},
      { format: OUTPUT_FORMATS.PLAIN },
      {},
      () => {},
      {},
      async () => scope,
    );

    return print.firstCall.args[0].split('\n').find((row) => row.includes('Latest version'));
  }

  it('should print the latest Core version', async () => {
    const row = await printLatestVersion();

    expect(row).to.include('23.1.0');
    expect(row).to.not.include('testnet');
  });

  it('should print n/a when the latest Core version is not known', async () => {
    scope.latestVersion = null;

    expect(await printLatestVersion()).to.include('n/a');
  });
});
