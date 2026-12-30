import { Listr } from 'listr2';
import { Observable } from 'rxjs';
import DashCoreLib from '@dashevo/dashcore-lib';
import getLocalSeedConfig from '../../../../config/getLocalSeedConfig.js';
import { applySingleNodeProfile } from '../../../../core/quorum/detectSingleNodeQuorumSupport.js';
import {
  applyRotatingQuorums,
  FIRST_ROTATING_WORK_HEIGHT,
  getRegistrationHeight,
  hasRotatingQuorums,
} from '../../../../core/quorum/rotatingQuorums.js';
import waitForNodesToHaveTheSameHeight from '../../../../core/waitForNodesToHaveTheSameHeight.js';
import waitForNodesToHaveTheSameSporks from '../../../../core/waitForNodesToHaveTheSameSporks.js';
import activateKnownCoreSporks from '../../../../core/activateKnownCoreSporks.js';

import { NETWORK_LOCAL, HPMN_COLLATERAL_AMOUNT } from '../../../../constants.js';

const { PrivateKey } = DashCoreLib;

export function collateralFunding(configGroup) {
  // A dedicated seed already contributes an extra collateral's worth of funds.
  return HPMN_COLLATERAL_AMOUNT * configGroup.length + (configGroup.length === 1 ? 100 : 0);
}

/**
 * @param {writeConfigTemplates} writeConfigTemplates
 * @param {startCore} startCore
 * @param {generateBlocks} generateBlocks
 * @param {waitForCoreSync} waitForCoreSync
 * @param {generateToAddressTask} generateToAddressTask
 * @param {registerMasternodeTask} registerMasternodeTask
 * @param {generateBlsKeys} generateBlsKeys
 * @param {enableCoreQuorumsTask} enableCoreQuorumsTask
 * @param {waitForMasternodesSync} waitForMasternodesSync
 * @param {ConfigFile} configFile
 * @param {DockerCompose} dockerCompose
 * @param {enableSingleNodeQuorumsTask} enableSingleNodeQuorumsTask
 * @param {enableRotatingQuorumsTask} enableRotatingQuorumsTask
 * @return {configureCoreTask}
 */
export default function configureCoreTaskFactory(
  writeConfigTemplates,
  startCore,
  generateBlocks,
  waitForCoreSync,
  generateToAddressTask,
  registerMasternodeTask,
  generateBlsKeys,
  enableCoreQuorumsTask,
  waitForMasternodesSync,
  configFile,
  dockerCompose,
  enableSingleNodeQuorumsTask,
  enableRotatingQuorumsTask,
) {
  const WAIT_FOR_NODES_TIMEOUT = 60 * 5 * 1000;

  /**
   * @param {CoreService} coreService
   * @param {number} targetHeight
   * @param {Object} task
   * @return {Promise<void>}
   */
  async function mineToHeight(coreService, targetHeight, task) {
    const blocksToGenerateInOneStep = 10;

    let { result: height } = await coreService.getRpcClient().getBlockCount();

    while (height < targetHeight) {
      const blocks = Math.min(blocksToGenerateInOneStep, targetHeight - height);

      await generateBlocks(coreService, blocks, NETWORK_LOCAL);

      height += blocks;

      // eslint-disable-next-line no-param-reassign
      task.output = `Height ${height} of ${targetHeight}`;
    }
  }

  /**
   * @typedef {configureCoreTask}
   * @param {Config[]} configGroup
   * @return {Listr}
   */
  function configureCoreTask(configGroup) {
    const single = configGroup.length === 1;
    const rotating = hasRotatingQuorums(configGroup);
    const seed = getLocalSeedConfig(configGroup);
    let chain;
    return new Listr([
      {
        task: async (ctx) => {
          const network = configGroup[0].get('network');
          const sporkPrivKey = new PrivateKey(undefined, network);
          const sporkAddress = sporkPrivKey.toAddress(network).toString();

          if (single) {
            const { pins: { core } } = await dockerCompose.prepareImages(seed, { serviceNames: ['core'] });
            const support = await dockerCompose.probeLocalCore(core);
            const profile = seed.get('core.local.chain.profile') ?? support.profile;
            if (profile === 'rotation' && support.profile !== profile) {
              throw new Error(`Core image ${core.displayRef} cannot form rotation quorums. Restore the previous image or run dashmate group reset --group local --hard (deletes chain and configs) and set up again.`);
            }
            if (profile === 'legacy') {
              const reason = support.profile === 'legacy'
                ? `Core image ${core.displayRef} cannot form llmq_test_dip0024 with one node.`
                : 'This chain retains the legacy single-node profile.';
              process.stderr.write(`${reason} qrinfo and trustless SPV are unavailable on this network. `
                + 'To enable them, set core.docker.image of the local config to a newer compatible image, '
                + "run dashmate group reset --group local --hard (DELETES this network's chain and configs), "
                + 'then run setup again.\n');
            }
            applySingleNodeProfile(seed, profile);
            chain = { profile, coreVersion: support.coreVersion, imageId: core.imageId };
          }

          const seedNodes = [{ host: seed.get('externalIp'), port: seed.get('core.p2p.port') }];

          if (rotating) {
            configGroup.forEach(applyRotatingQuorums);
          }

          configGroup.forEach((config) => {
            // Set seeds
            if (config !== seed) {
              config.set(
                'core.p2p.seeds',
                seedNodes,
              );
            }

            // Set sporks key
            config.set(
              'core.spork.address',
              sporkAddress,
            );

            config.set(
              'core.spork.privateKey',
              sporkPrivKey.toWIF(),
            );

            // Write configs
            writeConfigTemplates(config);
          });

          return new Listr([
            {
              title: 'Starting seed node as a wallet',
              task: async () => {
                ctx.coreService = await startCore(seed, {
                  wallet: true, addressIndex: true, expectedImageId: chain?.imageId,
                });
              },
            },
            {
              title: 'Create wallet',
              task: async () => {
                const disablePrivateKeys = false;
                const createBlankWallet = false;
                const walletPassphrase = '';
                const avoidReuse = false;
                const loadOnStartup = true;
                const descriptors = false;

                await ctx.coreService.getRpcClient().createWallet(
                  'main',
                  disablePrivateKeys,
                  createBlankWallet,
                  walletPassphrase,
                  avoidReuse,
                  descriptors,
                  loadOnStartup,
                );
              },
            },
            {
              title: 'Generating funds to use as a collateral for masternodes',
              task: () => generateToAddressTask(seed, collateralFunding(configGroup)),
            },
            {
              title: 'Mining up to the masternode registrations',
              enabled: () => rotating,
              task: (_, task) => mineToHeight(
                ctx.coreService,
                getRegistrationHeight(configGroup.filter((config) => config.get('core.masternode.enable')).length),
                task,
              ),
            },
            {
              title: 'Activating v19 and v20',
              enabled: () => !rotating,
              task: () => new Observable(async (observer) => {
                const dip3ActivationHeight = 901;
                const blocksToGenerateInOneStep = 10;

                let blocksGenerated = 0;
                let {
                  result: currentBlockHeight,
                } = await ctx.coreService.getRpcClient().getBlockCount();

                do {
                  ({
                    result: currentBlockHeight,
                  } = await ctx.coreService.getRpcClient().getBlockCount());

                  await generateBlocks(
                    ctx.coreService,
                    blocksToGenerateInOneStep,
                    NETWORK_LOCAL,
                    // eslint-disable-next-line no-loop-func
                    (blocks) => {
                      blocksGenerated += blocks;

                      observer.next(`${blocksGenerated} blocks generated`);
                    },
                  );
                } while (dip3ActivationHeight > currentBlockHeight);

                observer.complete();

                return this;
              }),
            },
            {
              title: 'Register masternodes',
              task: async () => {
                const masternodeConfigs = configGroup.filter((config) => config.get('core.masternode.enable'));

                const subTasks = masternodeConfigs.map((config, index) => ({
                  title: `Register ${config.getName()} masternode`,
                  task: () => new Listr([
                    {
                      title: 'Generate a masternode operator key',
                      task: async (task) => {
                        ctx.operator = await generateBlsKeys();

                        config.set('core.masternode.operator.privateKey', ctx.operator.privateKey);

                        configFile.markAsChanged();

                        // Write configs
                        writeConfigTemplates(config);

                        // eslint-disable-next-line no-param-reassign
                        task.output = `Public key: ${ctx.operator.publicKey}\nPrivate key: ${ctx.operator.privateKey}`;
                      },
                      options: { persistentOutput: true },
                    },
                    {
                      // first masternode has 10% operatorReward
                      task: () => registerMasternodeTask(config, true, index === 0 ? '10.00' : '0.00'),
                    },
                  ]),
                }));

                return new Listr(subTasks);
              },
            },
            {
              // The rotating quorums take members from the DKG cycles in these blocks.
              // Core stores those members for every cycle, whether or not its DKG
              // succeeds, so the masternodes do not have to run yet.
              title: 'Mining the cycles before the first rotating quorums',
              enabled: () => rotating,
              task: (_, task) => mineToHeight(ctx.coreService, FIRST_ROTATING_WORK_HEIGHT, task),
            },
            {
              title: 'Stopping wallet',
              task: async () => {
                await ctx.coreService.stop();
              },
            },
            {
              title: 'Starting nodes',
              task: async () => {
                ctx.coreServices = await Promise.all(
                  configGroup.map((config) => startCore(config, { expectedImageId: chain?.imageId })),
                );

                ctx.rpcClients = ctx.coreServices.map((coreService) => coreService.getRpcClient());

                ctx.seedCoreService = ctx.coreServices.find((coreService) => (
                  coreService.getConfig() === seed
                ));

                ctx.coreService = ctx.seedCoreService;
                ctx.seedRpcClient = ctx.seedCoreService.getRpcClient();
              },
            },
            {
              title: 'Force masternodes to sync',
              task: async () => {
                await Promise.all(ctx.coreServices.map((coreService) => (
                  // TODO: Rename function "wait -> force"
                  waitForMasternodesSync(coreService.getRpcClient())
                )));
              },
            },
            {
              title: 'Wait for nodes to have the same height',
              enabled: () => !single,
              task: () => waitForNodesToHaveTheSameHeight(
                ctx.rpcClients,
                WAIT_FOR_NODES_TIMEOUT,
              ),
            },
            {
              title: 'Enable sporks',
              task: async () => {
                const sporks = [
                  'SPORK_2_INSTANTSEND_ENABLED',
                  'SPORK_3_INSTANTSEND_BLOCK_FILTERING',
                  'SPORK_9_SUPERBLOCKS_ENABLED',
                  'SPORK_17_QUORUM_DKG_ENABLED',
                  'SPORK_19_CHAINLOCKS_ENABLED',
                ];

                await activateKnownCoreSporks(ctx.seedCoreService.getRpcClient(), sporks);
              },
            },
            {
              // A masternode that gets the first block of a DKG before the spork skips that DKG
              title: 'Wait for nodes to have the same sporks',
              enabled: () => !single,
              task: () => waitForNodesToHaveTheSameSporks(
                ctx.coreServices,
                WAIT_FOR_NODES_TIMEOUT,
              ),
            },
            {
              title: 'Wait for nodes to have the same height',
              enabled: () => !single,
              task: () => waitForNodesToHaveTheSameHeight(
                ctx.rpcClients,
                WAIT_FOR_NODES_TIMEOUT,
              ),
            },
            {
              title: 'Make sure masternodes are enabled',
              task: async () => {
                const { result: masternodesStatus } = await ctx.seedRpcClient.masternodelist('status');

                const hasNotEnabled = Boolean(
                  Object.values(masternodesStatus)
                    .find((status) => status !== 'ENABLED'),
                );

                if (hasNotEnabled) {
                  throw new Error('Not all masternodes are enabled');
                }
              },
            },
            {
              title: 'Wait for quorums to be enabled',
              task: () => {
                if (rotating) {
                  return enableRotatingQuorumsTask(ctx.seedCoreService, ctx.coreServices);
                }
                if (!single) { return enableCoreQuorumsTask(); }
                return enableSingleNodeQuorumsTask(ctx.seedCoreService, chain.profile, true, ctx.proTxHash)
                  .then(() => { seed.set('core.local.chain', chain); });
              },
            },
            {
              title: 'Wait for nodes to have the same height',
              enabled: () => !single,
              task: () => waitForNodesToHaveTheSameHeight(
                ctx.rpcClients,
                WAIT_FOR_NODES_TIMEOUT,
              ),
            },
            {
              title: 'Activating v21 fork',
              task: () => new Observable(async (observer) => {
                const dip3ActivationHeight = 1001;
                const blocksToGenerateInOneStep = 10;

                let blocksGenerated = 0;
                let {
                  result: currentBlockHeight,
                } = await ctx.coreService.getRpcClient().getBlockCount();

                do {
                  ({
                    result: currentBlockHeight,
                  } = await ctx.coreService.getRpcClient().getBlockCount());

                  await generateBlocks(
                    ctx.coreService,
                    blocksToGenerateInOneStep,
                    NETWORK_LOCAL,
                    // eslint-disable-next-line no-loop-func
                    (blocks) => {
                      blocksGenerated += blocks;

                      observer.next(`${blocksGenerated} blocks generated`);
                    },
                  );
                } while (dip3ActivationHeight > currentBlockHeight);

                observer.complete();

                return this;
              }),
            },
            {
              title: 'Wait for nodes to have the same height',
              enabled: () => !single,
              task: () => waitForNodesToHaveTheSameHeight(
                ctx.rpcClients,
                WAIT_FOR_NODES_TIMEOUT,
              ),
            },
            {
              title: 'Check genesis quorums and refresh signers',
              enabled: () => single,
              task: () => enableSingleNodeQuorumsTask(ctx.seedCoreService, chain.profile, false, ctx.proTxHash),
            },
            {
              title: 'Stopping nodes',
              task: async () => (Promise.all(
                ctx.coreServices.map((coreService) => coreService.stop()),
              )),
            },
          ]);
        },
      },
    ]);
  }

  return configureCoreTask;
}
