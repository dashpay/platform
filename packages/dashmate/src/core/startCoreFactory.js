import fs from 'node:fs';
import { isOwnMiner } from '../config/getLocalSeedConfig.js';
import writeWalletCoreConfig from './writeWalletCoreConfig.js';
import CoreService from './CoreService.js';

/**
 * @param {createRpcClient} createRpcClient
 * @param {waitForCoreStart} waitForCoreStart
 * @param {waitForCoreSync} waitForCoreSync
 * @param {DockerCompose} dockerCompose
 * @param {getConnectionHost} getConnectionHost
 * @param {ensureFileMountExists} ensureFileMountExists
 * @param {HomeDir} homeDir
 * @param {renderTemplate} renderTemplate
 * @return {startCore}
 */
export default function startCoreFactory(
  createRpcClient,
  waitForCoreStart,
  waitForCoreSync,
  dockerCompose,
  getConnectionHost,
  ensureFileMountExists,
  homeDir,
  renderTemplate,
) {
  /**
   * @typedef startCore
   * @param {Config} config
   * @param {Object} [options]
   * @param {boolean} [options.wallet=false]
   * @param {boolean} [options.addressIndex=false]
   * @param {string} [options.expectedImageId]
   * @return {CoreService}
   */
  async function startCore(config, options = {}) {
    // eslint-disable-next-line no-param-reassign
    options = {
      wallet: false,
      addressIndex: false,
      ...options,
    };

    const isMasternode = config.get('core.masternode.enable');

    const walletOverride = options.wallet && isOwnMiner(config);
    if (isMasternode && !options.wallet) {
      // Check operatorPrivateKey is set (error will be thrown if not)
      config.get('core.masternode.operator.privateKey', true);
    }

    // Run Core service
    const coreCommand = [
      'dashd',
    ];

    if (options.addressIndex) {
      coreCommand.push('--addressindex=1');
    }

    if (options.wallet) {
      if (isMasternode && !walletOverride) {
        throw new Error('You cannot run masternode with wallet mode on');
      }

      if (walletOverride) { coreCommand.push('-conf=/dash.wallet.conf', '-allowignoredconf=1'); }
      coreCommand.push('--disablewallet=0');
    } else {
      coreCommand.push('--disablewallet=1');
    }

    const logFilePath = config.get('core.log.filePath');
    if (logFilePath !== null) {
      ensureFileMountExists(logFilePath, 0o666);
    }

    const runOptions = ['--service-ports', '--detach'];
    const walletFile = walletOverride && writeWalletCoreConfig(config, homeDir, renderTemplate);
    try {
      if (walletFile) { runOptions.push('--volume', `${walletFile}:/dash.wallet.conf:ro`); }
      const container = await dockerCompose.runService(config, 'core', coreCommand, runOptions, options.expectedImageId);
      const rpcClient = createRpcClient({
        port: config.get('core.rpc.port'),
        user: 'dashmate',
        pass: config.get('core.rpc.users.dashmate.password'),
        host: await getConnectionHost(config, 'core', 'core.rpc.host'),
      });
      const service = new CoreService(config, rpcClient, container);
      try {
        await waitForCoreStart(service);
        return service;
      } catch (error) {
        await service.stop();
        throw error;
      }
    } finally {
      if (walletFile) { fs.rmSync(walletFile, { force: true }); }
    }
  }

  return startCore;
}
