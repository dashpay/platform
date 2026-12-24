import { Flags } from '@oclif/core';
import { OUTPUT_FORMATS } from '../../constants.js';
import colors from '../../status/colors.js';
import ConfigBaseCommand from '../../oclif/command/ConfigBaseCommand.js';
import { MasternodeStateEnum } from '../../status/enums/masternodeState.js';
import { ServiceStatusEnum } from '../../status/enums/serviceStatus.js';
import { getAutoUpdateActivation } from '../../update/autoUpdateScheduler.js';
import printObject from '../../printers/printObject.js';
import { emergencySwitchStatusRows } from '../../status/emergencySwitches.js';

export function describeAutoUpdate({
  mode, lastTickAt, outcome, newerOutsidePolicy, packageOutcome, packageState, recoveryMessage, message,
}) {
  const elapsed = Date.now() - Date.parse(lastTickAt);
  const check = Number.isFinite(elapsed)
    ? `last check ${Math.max(0, Math.floor(elapsed / 3600000))}h ago`
    : 'never checked';
  const status = outcome ? ` (${outcome.replaceAll('-', ' ')})` : '';
  const shared = packageOutcome && (packageOutcome !== outcome || packageState)
    ? ` · package ${packageOutcome.replaceAll('-', ' ')}${packageState ? ` (${packageState})` : ''}` : '';
  const outside = newerOutsidePolicy ? ` · ${newerOutsidePolicy} is outside this policy` : '';
  const interrupted = recoveryMessage ? ` · ${recoveryMessage}` : '';
  const deferral = message ? ` · ${message}` : '';
  return `${mode} · ${check}${status}${shared}${outside}${deferral}${interrupted}`;
}

export default class StatusCommand extends ConfigBaseCommand {
  static description = 'Show status overview';

  static flags = {
    ...ConfigBaseCommand.flags,
    format: Flags.string({
      description: 'display output format',
      default: OUTPUT_FORMATS.PLAIN,
      options: Object.values(OUTPUT_FORMATS),
    }),
  };

  /**
   * @param {Object} args
   * @param {Object} flags
   * @param {dockerCompose} dockerCompose
   * @param {getOverviewScope} getOverviewScope
   * @param {Config} config
   * @return {Promise<void>}
   */
  async runWithDependencies(
    args,
    flags,
    dockerCompose,
    getOverviewScope,
    config,
    homeDir,
  ) {
    const plain = {
      Network: 'n/a',
      'Core Version': 'n/a',
      'Core Status': 'n/a',
      'Core Service Status': 'n/a',
      'Core Size': 'n/a',
      'Core Height': 'n/a',
      'Core Sync Progress': 'n/a',
      'Masternode Enabled': 'n/a',
      'Masternode State': 'n/a',
      'Masternode ProTX': 'n/a',
      'PoSe Penalty': 'n/a',
      'Last paid block': 'n/a',
      'Last paid time': 'n/a',
      'Payment queue position': 'n/a',
      'Next payment time': 'n/a',
      'Platform Enabled': 'n/a',
      'Platform Status': 'n/a',
      'Platform Version': 'n/a',
      'Platform Block Height': 'n/a',
      'Platform Peers': 'n/a',
      'Platform Network': 'n/a',
    };

    const scope = await getOverviewScope(config);

    if (flags.format === OUTPUT_FORMATS.PLAIN) {
      const {
        network, core, masternode, platform, autoUpdate,
      } = scope;
      const {
        dockerStatus, serviceStatus, version, verificationProgress, sizeOnDisk, blockHeight,
      } = core;

      plain.Network = network || 'n/a';
      plain['Core Version'] = version || 'n/a';
      plain['Core Status'] = dockerStatus || 'n/a';
      plain['Core Service Status'] = colors.status(serviceStatus)(serviceStatus) || 'n/a';
      plain['Core Size'] = sizeOnDisk ? `${(sizeOnDisk / 1024 / 1024 / 1024).toFixed(2)} GB` : 'n/a';
      plain['Core Height'] = blockHeight || 'n/a';

      if (serviceStatus === ServiceStatusEnum.syncing) {
        plain['Core Sync Progress'] = verificationProgress ? `${(verificationProgress * 100).toFixed(2)}%` : 'n/a';
      }

      plain['Masternode Enabled'] = masternode.enabled || 'n/a';

      if (masternode.enabled) {
        plain['Masternode State'] = masternode.state || 'n/a';

        if (masternode.state === MasternodeStateEnum.READY) {
          const {
            poSePenalty,
            lastPaidHeight,
            lastPaidTime,
            paymentQueuePosition,
            nextPaymentTime,
          } = masternode.nodeState;
          const { evonodeEnabled, masternodeEnabled } = masternode;

          plain['Masternode ProTX'] = masternode.proTxHash || 'n/a';
          plain['PoSe Penalty'] = colors.poSePenalty(
            poSePenalty,
            masternodeEnabled,
            evonodeEnabled,
          )(`${poSePenalty}`) || 'n/a';
          plain['Last paid block'] = lastPaidHeight || 'n/a';
          plain['Last paid time'] = lastPaidHeight === 0 ? 'Never' : (lastPaidTime || 'n/a');
          plain['Payment queue position'] = paymentQueuePosition || 'n/a';
          plain['Next payment time'] = nextPaymentTime || 'n/a';
        }
      }

      plain['Platform Enabled'] = platform.enabled || 'n/a';

      if (platform.enabled) {
        const platformStatus = platform.tenderdash.serviceStatus !== ServiceStatusEnum.up
          ? platform.tenderdash.serviceStatus
          : platform.drive.serviceStatus;

        plain['Platform Status'] = colors.status(platformStatus)(platformStatus) || 'n/a';

        if (platform.tenderdash.serviceStatus === ServiceStatusEnum.up) {
          plain['Platform Version'] = platform.drive.version || 'n/a';
          plain['Platform Block Height'] = platform.tenderdash.latestBlockHeight || 'n/a';
          plain['Platform Peers'] = platform.tenderdash.peers || 'n/a';
          plain['Platform Network'] = platform.tenderdash.network || 'n/a';
        }

        Object.assign(plain, emergencySwitchStatusRows(platform.emergencySwitches));
      }

      if (autoUpdate) {
        plain['Auto-update'] = describeAutoUpdate(autoUpdate);
        if (autoUpdate.mode !== 'off' && autoUpdate.lastTickAt === null) {
          try {
            plain['Auto-update'] += ` · ${await getAutoUpdateActivation(homeDir)}`;
          } catch (error) {
            plain['Auto-update'] += ` · ${error.message}`;
          }
        }
      }
      return printObject(plain, flags.format);
    }

    return printObject(scope, flags.format);
  }
}
