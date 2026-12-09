import fs from 'fs';
import path from 'path';
import getBaseConfigFactory from '../../../../configs/defaults/getBaseConfigFactory.js';
import { PACKAGE_ROOT_DIR } from '../../../../src/constants.js';
import analyseCoreFactory from '../../../../src/doctor/analyse/analyseCoreFactory.js';
import { SEVERITY } from '../../../../src/doctor/Prescription.js';
import Samples from '../../../../src/doctor/Samples.js';

const BLOCKCHAIN_SYNC_PROBLEM = 'Core is syncing blockchain data. Some node services may be temporarily unresponsive';

/**
 * @param {string} value
 * @return {string}
 */
function stripAnsi(value) {
  const escape = String.fromCharCode(27);

  return value.replace(new RegExp(`${escape}\\[[0-9;]*m`, 'g'), '');
}

/**
 * Read an `mnsync status` response captured from a Dash Core v24.0.3 node
 *
 * @param {string} name
 * @return {Object}
 */
function readMnsyncStatus(name) {
  return JSON.parse(fs.readFileSync(
    path.join(PACKAGE_ROOT_DIR, 'test/fixtures/coreRpc/24.0.3', name),
    'utf8',
  ));
}

describe('analyseCoreFactory', () => {
  let analyseCore;
  let samples;

  beforeEach(() => {
    samples = new Samples();
    samples.setDashmateConfig(getBaseConfigFactory()());
    samples.setServiceInfo('core', 'blockchainInfo', { verificationprogress: 0.42 });

    analyseCore = analyseCoreFactory();
  });

  it('should report a node that is still syncing blocks, with its progress', () => {
    samples.setServiceInfo('core', 'masternodeSyncStatus', readMnsyncStatus('mnsync-status-blockchain.json'));

    const problems = analyseCore(samples);

    expect(problems).to.have.lengthOf(1);
    expect(problems[0].getDescription()).to.equal(BLOCKCHAIN_SYNC_PROBLEM);
    expect(problems[0].getSolution()).to.include('42.0% complete');
    expect(problems[0].getSeverity()).to.equal(SEVERITY.MEDIUM);
  });

  // Core keeps IsSynced false after the blocks are in, until it has also
  // fetched governance data. Telling the operator to wait for a block sync
  // that has finished sends them after the wrong thing.
  it('should report governance sync separately once the blocks are synced', () => {
    samples.setServiceInfo('core', 'masternodeSyncStatus', readMnsyncStatus('mnsync-status-governance.json'));

    const problems = analyseCore(samples);

    expect(problems).to.have.lengthOf(1);
    expect(problems[0].getDescription()).to.not.equal(BLOCKCHAIN_SYNC_PROBLEM);
    expect(problems[0].getDescription()).to.include('governance');
    expect(problems[0].getSeverity()).to.equal(SEVERITY.LOW);
  });

  it('should report nothing for a fully synced node', () => {
    samples.setServiceInfo('core', 'masternodeSyncStatus', readMnsyncStatus('mnsync-status.json'));

    expect(analyseCore(samples)).to.be.empty();
  });

  // Core reports OPERATOR_KEY_CHANGED when the registration names an operator
  // key other than the one this node runs with. The node gets its operator key
  // only from the config option, and Core reads it only when it starts, so the
  // hint has to name the option, how the service files get the new key, and
  // the restart that follows.
  describe('a node whose operator key changed', () => {
    let config;
    let solution;

    beforeEach(() => {
      config = getBaseConfigFactory()();
      config.set('core.masternode.enable', true);
      samples.setDashmateConfig(config);
      samples.setServiceInfo('core', 'masternodeStatus', { state: 'OPERATOR_KEY_CHANGED' });

      const [problem] = analyseCore(samples);
      solution = stripAnsi(problem.getSolution());
    });

    it('should name the option that holds the operator key, in this node\'s config', () => {
      expect(solution).to.contain('configs.base.core.masternode.operator.privateKey');
      expect(() => config.get('core.masternode.operator.privateKey')).to.not.throw();
    });

    // A key given as an argument stays in the shell history and the process
    // list, and `config set` prints the value it saved
    it('should not have the key typed on a command line', () => {
      const commands = solution.split('\n')
        .map((line) => line.trim())
        .filter((line) => line.startsWith('dashmate '));

      expect(solution, solution).to.not.match(/dashmate config set/);
      commands.forEach((command) => {
        expect(command, command).to.not.match(/privateKey|<operator/i);
      });
    });

    // An edit of the config file reaches Core only once the service files are
    // rendered from it, and Core reads it only once it restarts
    it('should render the service files and then restart the node it names', () => {
      const render = solution.indexOf('dashmate config render --config base');
      const restart = solution.indexOf('dashmate restart --config base --safe');

      expect(render, solution).to.be.at.least(0);
      expect(restart, solution).to.be.greaterThan(render);
    });
  });
});
