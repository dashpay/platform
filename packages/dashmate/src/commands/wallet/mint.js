import { Listr } from 'listr2';
import { Args, Flags } from '@oclif/core';

import { isOwnMiner } from '../../config/getLocalSeedConfig.js';
import { NETWORK_LOCAL } from '../../constants.js';
import ConfigBaseCommand from '../../oclif/command/ConfigBaseCommand.js';
import MuteOneLineError from '../../oclif/errors/MuteOneLineError.js';

export default class MintCommand extends ConfigBaseCommand {
  static description = `Mint tDash

Mint given amount of tDash to a new or specified address
`;

  static args = {
    amount: Args.string(
      {
        name: 'amount',
        required: true,
        description: 'amount of tDash to be generated to address',
        parse: (input) => parseInt(input, 10),
      },
    ),
  };

  static flags = {
    ...ConfigBaseCommand.flags,
    address: Flags.string({ char: 'a', description: 'use recipient address instead of creating new', default: null }),
  };

  /**
   * @param {Object} args
   * @param {Object} flags
   * @param {generateToAddressTask} generateToAddressTask
   * @param {Config} config
   * @param {startCore} startCore
   * @param {waitForMasternodesSync} waitForMasternodesSync
   * @param {enableSingleNodeQuorumsTask} enableSingleNodeQuorumsTask
   * @return {Promise<void>}
   */
  async runWithDependencies(
    {
      amount,
    },
    {
      address,
      verbose: isVerbose,
    },
    generateToAddressTask,
    config,
    startCore,
    waitForMasternodesSync,
    enableSingleNodeQuorumsTask,
  ) {
    const network = config.get('network');

    if (network !== NETWORK_LOCAL) {
      throw new Error('Only local network supports generation of dash');
    }

    const single = isOwnMiner(config);
    if (config.get('core.masternode.enable') && !single) {
      throw new Error('A masternode doesn\'t support generation of dash');
    }

    const tasks = new Listr(
      [
        {
          title: `Generate ${amount} dash to address`,
          task: () => generateToAddressTask(config, amount),
        },
        {
          title: 'Refresh local quorums',
          enabled: () => single,
          task: async (ctx) => {
            try {
              const signer = await startCore(config, { wallet: false });
              try {
                await waitForMasternodesSync(signer.getRpcClient());
                await enableSingleNodeQuorumsTask(signer, config.get('core.local.chain.profile'), false);
              } finally {
                await signer.stop();
              }
            } catch (error) {
              throw new Error(`${amount} DASH were minted to ${ctx.address}. Forming new quorums failed: ${error.message}. Do not mint again. After the network starts, the next DKG cycle repairs this.`);
            }
          },
        },
      ],
      {
        renderer: isVerbose ? 'verbose' : 'default',
        rendererOptions: {
          showTimer: isVerbose,
          clearOutput: false,
          collapse: false,
          showSubtasks: true,
        },
      },
    );

    try {
      await tasks.run({
        address,
        network,
      });
    } catch (e) {
      throw new MuteOneLineError(e);
    }
  }
}
