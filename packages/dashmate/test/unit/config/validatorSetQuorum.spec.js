import { expect } from 'chai';
import HomeDir from '../../../src/config/HomeDir.js';
import getBaseConfigFactory from '../../../configs/defaults/getBaseConfigFactory.js';
import getLocalConfigFactory from '../../../configs/defaults/getLocalConfigFactory.js';
import getMainnetConfigFactory from '../../../configs/defaults/getMainnetConfigFactory.js';
import getTestnetConfigFactory from '../../../configs/defaults/getTestnetConfigFactory.js';

// The size of each LLMQ type Platform runs its validator sets with, as Core sets it.
const QUORUM_SIZES = {
  4: 100, // llmq_100_67
  6: 25, // llmq_25_67
  106: 3, // llmq_test_platform
  107: 12, // llmq_devnet_platform
};

describe('Validator set quorum', () => {
  let homeDir;
  let configs;

  beforeEach(() => {
    homeDir = HomeDir.createTemp();
    const getBaseConfig = getBaseConfigFactory(homeDir);

    configs = {
      base: getBaseConfig(),
      local: getLocalConfigFactory(getBaseConfig)(),
      mainnet: getMainnetConfigFactory(homeDir, getBaseConfig)(),
      testnet: getTestnetConfigFactory(homeDir, getBaseConfig)(),
    };
  });

  afterEach(() => {
    homeDir.remove();
  });

  // Drive takes documents with random values only in blocks that do not hand the
  // chain over to another quorum, and the last member of a quorum always does. A
  // quorum of one member would never take any.
  ['base', 'local', 'mainnet', 'testnet'].forEach((name) => {
    it(`should have more than one member in the ${name} config`, () => {
      const llmqType = configs[name].get('platform.drive.abci.validatorSet.quorum.llmqType');

      expect(QUORUM_SIZES).to.have.property(String(llmqType));
      expect(QUORUM_SIZES[llmqType]).to.be.above(1);
    });
  });
});
