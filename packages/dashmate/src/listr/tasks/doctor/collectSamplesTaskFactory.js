import fs from 'fs';
import { Listr } from 'listr2';
import path from 'path';
import process from 'process';
import si from 'systeminformation';
import { replicaImageState } from '../../../update/pinnedImage.js';
import detectInstallMethod from '../../../update/detectInstallMethod.js';
import obfuscateConfig, { REDACTED_VALUE } from '../../../config/obfuscateConfig.js';
import createSecretScrubber from '../../../doctor/createSecretScrubber.js';
import getSampleFreeTextFields from '../../../doctor/getSampleFreeTextFields.js';
import { DASHMATE_VERSION, NETWORK_LOCAL } from '../../../constants.js';
import LegoCertificate from '../../../ssl/letsencrypt/LegoCertificate.js';
import Certificate from '../../../ssl/zerossl/Certificate.js';
import probeGatewayCertificate from '../../../ssl/probeGatewayCertificate.js';
import providers from '../../../status/providers.js';
import deriveTenderdashNodeId from '../../../tenderdash/deriveTenderdashNodeId.js';
import probeActivationState, {
  ACTIVATION_REASON,
  probeConfigFormatMigrated,
} from '../../../update/probeActivationState.js';
import { getOptionValue, isOption } from '../../../util/commandLineOption.js';
import maskOperatorIdentity, { getOperatorIdentity } from '../../../util/maskOperatorIdentity.js';
import obfuscateObjectRecursive from '../../../util/obfuscateObjectRecursive.js';
import validateSslCertificateFiles from '../../prompts/validators/validateSslCertificateFiles.js';

/**
 *
 * @param {string} url
 * @return {Promise<string>}
 */
async function fetchTextOrError(url) {
  try {
    const response = await fetch(url);

    return await response.text();
  } catch (e) {
    return e.toString();
  }
}

/**
 * @param {DockerCompose} dockerCompose
 * @param {createRpcClient} createRpcClient
 * @param {getConnectionHost} getConnectionHost
 * @param {createTenderdashRpcClient} createTenderdashRpcClient
 * @param {getServiceList} getServiceList
 * @param {getOperatingSystemInfo} getOperatingSystemInfo
 * @param {HomeDir} homeDir
 * @param {validateZeroSslCertificate} validateZeroSslCertificate
 * @param {validateLetsEncryptCertificate} validateLetsEncryptCertificate
 * @param {checkGatewayCertificate} checkGatewayCertificate
 * @param {RenewalRecordRepository} renewalRecordRepository
 * @param {ConfigFile} configFile
 * @param {getConfigFileMigrations} getConfigFileMigrations
 * @param {Docker} [docker]
 * @return {collectSamplesTask}
 */
/**
 * @param {Object} data - mutated in place
 * @param {function(string): string} scrub - masks the config's secrets
 * @param {string[]|null} [freeTextFields] - the only fields to rewrite, for
 *   a sample whose other fields are facts doctor decides on. Matched by the
 *   name of the field holding each value, which is all the samples given one
 *   here need: the SSL check's free text is its `data`, rewritten whole.
 */
function obfuscateOperatorName(data, scrub, freeTextFields = null) {
  const identity = getOperatorIdentity();

  obfuscateObjectRecursive(data, (field, value) => {
    if (freeTextFields !== null && !freeTextFields.includes(field)) {
      return value;
    }

    return maskOperatorIdentity(typeof value === 'string' ? scrub(value) : value, identity);
  });
}

/**
 * @param {string|undefined} text
 * @param {function(string): string} scrub - masks the config's secrets
 * @return {string|undefined}
 */
function hideOperatorNameIn(text, scrub) {
  return maskOperatorIdentity(typeof text === 'string' ? scrub(text) : text, getOperatorIdentity());
}

/**
 * @param {*} entry - a `NAME=value` string
 * @return {string}
 */
function redactEnvironmentEntry(entry) {
  if (typeof entry !== 'string') {
    return REDACTED_VALUE;
  }

  const separatorIndex = entry.indexOf('=');

  // Docker reports every variable as NAME=value, so an entry without a
  // separator is not a name it is safe to assume
  if (separatorIndex === -1) {
    return REDACTED_VALUE;
  }

  // A variable set to nothing has nothing to hide, and that it is empty can
  // be what is wrong with it
  if (separatorIndex === entry.length - 1) {
    return entry;
  }

  return `${entry.slice(0, separatorIndex)}=${REDACTED_VALUE}`;
}

/**
 * Keep the names of a container's environment variables and drop their values.
 *
 * Services receive their credentials through the environment, and a report is
 * what an operator hands to whoever is helping them. The values are not worth
 * keeping: each one either repeats the dashmate config, which the report
 * carries with its secrets hidden, or comes with the image, which the inspect
 * output names. The names stay, because which variables a container was
 * started with tells one created before a variable existed apart from one
 * created after.
 *
 * Every value goes, not only those whose name looks secret, so a variable
 * added later is covered without anyone having to remember to list it.
 *
 * @param {Object} inspect - mutated in place
 */
function redactContainerEnvironment(inspect) {
  const environment = inspect?.Config?.Env;

  if (environment === undefined || environment === null) {
    return;
  }

  // eslint-disable-next-line no-param-reassign
  inspect.Config.Env = Array.isArray(environment)
    ? environment.map(redactEnvironmentEntry)
    : REDACTED_VALUE;
}

/**
 * @param {*[]} command
 * @param {*} [before] - the argument the command follows, if it continues
 *   another one
 * @return {string[]} the values in the command that can carry a secret: the
 *   value of each `-name=value` option, a value given as the argument after
 *   its option, and a whole shell command line
 */
function collectCommandValues(command, before = undefined) {
  const values = [];

  command.forEach((argument, index) => {
    if (typeof argument !== 'string') {
      return;
    }

    const previous = index === 0 ? before : command[index - 1];
    const inlineValue = getOptionValue(argument);

    if (inlineValue !== null) {
      values.push(inlineValue);
    }

    if (/\s/.test(argument)
      || (!isOption(argument) && isOption(previous) && getOptionValue(previous) === null)) {
      values.push(argument);
    }
  });

  return values;
}

/**
 * Leave the command a container runs out of its inspect sample, and say what
 * in it can be a secret.
 *
 * Options are how some operators pass a service a key or a password, and an
 * image can bring credentials of its own that the config does not know. A
 * command line has too many ways of carrying one - a value after its option,
 * a value starting with a hyphen, a positional argument to a shell script -
 * to mask it argument by argument, and no doctor analyser reads it, so the
 * startup command and the health check command are replaced whole. The
 * executable, in `Path`, stays.
 *
 * Docker runs the entrypoint with the command after it, so an option at the
 * end of the entrypoint takes its value from the start of the command.
 *
 * @param {Object} inspect - mutated in place
 * @return {string[]} the values that can be secrets, for the container's logs
 *   to be scrubbed of
 */
function omitContainerCommand(inspect) {
  const config = inspect?.Config;
  const entrypoint = config?.Entrypoint;

  const commands = [
    [inspect, 'Args', undefined],
    [config, 'Cmd', Array.isArray(entrypoint) ? entrypoint[entrypoint.length - 1] : undefined],
    [config, 'Entrypoint', undefined],
    [config?.Healthcheck, 'Test', undefined],
  ];

  const values = [];

  for (const [holder, field, before] of commands) {
    const command = holder?.[field];

    if (command === undefined || command === null) {
      continue;
    }

    if (Array.isArray(command)) {
      // Appended one by one: a command can hold more arguments than a call
      // can take spread
      for (const value of collectCommandValues(command, before)) {
        values.push(value);
      }
    } else if (typeof command === 'string') {
      values.push(command);
    }

    holder[field] = REDACTED_VALUE;
  }

  // What the health check printed goes with its command: a probe can print a
  // value the image brings. Its status, times and exit code stay.
  const healthLog = inspect?.State?.Health?.Log;

  if (Array.isArray(healthLog)) {
    for (const entry of healthLog) {
      if (entry !== null && typeof entry === 'object' && 'Output' in entry) {
        entry.Output = REDACTED_VALUE;
      }
    }
  }

  return values;
}

export default function collectSamplesTaskFactory(
  dockerCompose,
  createRpcClient,
  getConnectionHost,
  createTenderdashRpcClient,
  getServiceList,
  getOperatingSystemInfo,
  homeDir,
  validateZeroSslCertificate,
  validateLetsEncryptCertificate,
  checkGatewayCertificate,
  renewalRecordRepository,
  configFile,
  getConfigFileMigrations,
  docker,
) {
  /**
   * Whether a config is a node this host runs, and so one that has to be restarted after an
   * upgrade.
   *
   * `base` is the template every config is made from. Local network configs are run and
   * restarted through their group. A config that was never set up is probed like any other:
   * whether a node runs is read from its containers, not inferred from its settings.
   *
   * @param {Config} nodeConfig
   * @return {boolean}
   */
  function isNodeConfig(nodeConfig) {
    return nodeConfig.getName() !== 'base' && nodeConfig.get('network') !== NETWORK_LOCAL;
  }

  /**
   * @param {Object} probeResult
   * @param {function(string): string} scrub
   * @return {Object}
   */
  function hideOperatorNameInMessage(probeResult, scrub) {
    return { ...probeResult, message: hideOperatorNameIn(probeResult.message, scrub) };
  }

  /**
   * Whether every node on the host runs this dashmate, decided by probeActivationState.
   *
   * Host-wide rather than only the config being doctored: one dashmate binary serves every node
   * on the host, and an upgrade leaves each of them to be restarted.
   *
   * @param {Samples} samples
   * @param {function(string): string} scrub
   * @return {Promise<Object>}
   */
  async function sampleActivation(samples, scrub) {
    if (samples.getStringifiedDockerError()) {
      return {
        dashmateVersion: DASHMATE_VERSION,
        error: 'Docker is not available, see the Docker installation error',
      };
    }

    try {
      // One version for the whole config file, so it is read once for every node
      const migration = await probeConfigFormatMigrated({
        configFilePath: homeDir.joinPath('config.json'),
        getConfigFileMigrations,
      });

      const configs = [];

      for (const nodeConfig of configFile.getAllConfigs().filter(isNodeConfig)) {
        const verdict = await probeActivationState(nodeConfig, {
          migration,
          dockerCompose,
          docker,
        });

        const sampled = {
          name: nodeConfig.getName(),
          masternode: nodeConfig.get('core.masternode.enable') === true,
          platform: nodeConfig.get('platform.enable') === true,
          state: verdict.state,
          reason: verdict.reason,
          message: hideOperatorNameIn(verdict.message, scrub),
          helper: hideOperatorNameInMessage(verdict.helper, scrub),
        };

        // A helper that is not running says nothing about the rest of the node, which may
        // still run what the previous dashmate started.
        if (verdict.helper.reason === ACTIVATION_REASON.HELPER_NOT_RUNNING) {
          sampled.nodeRunning = await dockerCompose.isNodeRunning(nodeConfig)
            .catch(() => null);
        }

        configs.push(sampled);
      }

      return {
        dashmateVersion: DASHMATE_VERSION,
        migration: hideOperatorNameInMessage(migration, scrub),
        configs,
      };
    } catch (e) {
      return {
        dashmateVersion: DASHMATE_VERSION,
        error: hideOperatorNameIn(e?.message ?? String(e), scrub),
      };
    }
  }

  /**
   * @typedef {function} collectSamplesTask
   * @param config
   * @return {Listr}
   */
  function collectSamplesTask(config) {
    // Secrets are taken out of collected text before the operator's identity
    // is masked in it, which could otherwise rewrite part of a secret
    const scrub = createSecretScrubber(config);

    return new Listr(
      [
        {
          title: 'System information',
          task: async (ctx) => {
            // Sample docker installation errors
            try {
              await dockerCompose.throwErrorIfNotInstalled();
            } catch (e) {
              ctx.samples.setDockerError(e);
            }

            // Operating system info
            const osInfo = await getOperatingSystemInfo();

            if (/debian|ubuntu/i.test(osInfo.osInfo?.distro ?? '')) {
              osInfo.dashmateInstallMethod = (await detectInstallMethod()).method;
            }
            ctx.samples.setSystemInfo(osInfo);
          },
        },
        {
          title: 'Dashmate version of each node',
          task: async (ctx) => {
            ctx.samples.setActivation(await sampleActivation(ctx.samples, scrub));
          },
        },
        {
          title: 'Configuration',
          task: async (ctx) => {
            ctx.samples.setDashmateVersion(DASHMATE_VERSION);
            ctx.samples.setDashmateConfig(obfuscateConfig(config));

            // Tenderdash takes its ID from the node key, which the sampled
            // config has redacted. The ID itself is public: Tenderdash
            // announces it to every peer. The schema requires the node object
            // but not the key in it, so the key is read off the object.
            const nodeKey = config.get('platform.enable')
              ? config.get('platform.drive.tenderdash.node').key
              : null;

            if (typeof nodeKey === 'string') {
              ctx.samples.setServiceInfo('drive_tenderdash', 'nodeIdFromKey', deriveTenderdashNodeId(nodeKey));
            }

            return new Listr([
              {
                enabled: () => config.get('platform.enable'),
                title: 'Gateway SSL certificates',
                task: async () => {
                  // The private key permissions are collected for every provider,
                  // since a key readable by other users is a problem regardless
                  // of how it was obtained. Windows reports a writable file as
                  // 0666 whatever its ACL allows, so its mode says nothing there.
                  const privateKeyFilePath = homeDir.joinPath(
                    config.getName(),
                    'platform',
                    'gateway',
                    'ssl',
                    'private.key',
                  );

                  if (process.platform !== 'win32' && fs.existsSync(privateKeyFilePath)) {
                    ctx.samples.setServiceInfo(
                      'gateway',
                      'sslPrivateKeyMode',
                      // eslint-disable-next-line no-bitwise
                      fs.statSync(privateKeyFilePath).mode & 0o777,
                    );
                  }

                  if (!config.get('platform.gateway.ssl.enabled')) {
                    ctx.samples.setServiceInfo('gateway', 'ssl', {
                      error: 'disabled',
                    });

                    return;
                  }

                  switch (config.get('platform.gateway.ssl.provider')) {
                    case 'self-signed': {
                      ctx.samples.setServiceInfo('gateway', 'ssl', {
                        error: 'self-signed',
                      });

                      return;
                    }
                    case 'zerossl': {
                      const {
                        error,
                        data,
                      } = await validateZeroSslCertificate(
                        config,
                        Certificate.EXPIRATION_LIMIT_DAYS,
                      );

                      obfuscateOperatorName(data, scrub);

                      ctx.samples.setServiceInfo('gateway', 'ssl', {
                        error,
                        data,
                      });

                      return;
                    }
                    case 'letsencrypt': {
                      const {
                        error,
                        data,
                      } = await validateLetsEncryptCertificate(
                        config,
                        LegoCertificate.EXPIRATION_LIMIT_DAYS,
                      );

                      // The contact address is left out, as it is from the
                      // config copy, which says whether it is set
                      delete data?.email;

                      obfuscateOperatorName(data, scrub);

                      ctx.samples.setServiceInfo('gateway', 'ssl', {
                        error,
                        data,
                      });

                      return;
                    }
                    case 'file': {
                      // SSL certificate
                      const certificatesDir = homeDir.joinPath(
                        config.getName(),
                        'platform',
                        'gateway',
                        'ssl',
                      );

                      const chainFilePath = path.join(certificatesDir, 'bundle.crt');
                      const privateFilePath = path.join(certificatesDir, 'private.key');

                      const data = {
                        chainFilePath,
                        privateFilePath,
                      };

                      obfuscateOperatorName(data, scrub);

                      if (!fs.existsSync(chainFilePath) || !fs.existsSync(privateFilePath)) {
                        ctx.samples.setServiceInfo('gateway', 'ssl', {
                          error: 'not-exist',
                          data,
                        });

                        return;
                      }

                      const isValid = validateSslCertificateFiles(chainFilePath, privateFilePath);

                      if (!isValid) {
                        ctx.samples.setServiceInfo('gateway', 'ssl', {
                          error: 'not-valid',
                          data,
                        });
                      }

                      return;
                    }
                    default:
                      throw new Error('Unknown SSL provider');
                  }
                },
              },
              {
                // Judged where the files are, because an archived report is
                // analysed somewhere else entirely. This is also the only
                // certificate sample a stopped node produces: the probe below
                // needs a listener to answer it, and the documented upgrade
                // procedure leaves the gateway down.
                enabled: () => config.get('platform.enable'),
                title: 'Gateway certificate files',
                task: async () => {
                  const verdict = checkGatewayCertificate(config);

                  const installed = {
                    status: verdict.status,
                    reasons: verdict.reasons,
                    warnings: verdict.warnings,
                    skipped: verdict.skipped,
                    provider: verdict.provider,
                    expiresInDays: verdict.expiresInDays,
                    validTo: verdict.installed
                      ? verdict.installed.validTo.toUTCString()
                      : null,
                    // When this certificate was issued, which is what says
                    // whether a recorded renewal failure came before it. A
                    // failure the certificate outlives has been overtaken.
                    validFrom: verdict.installed
                      ? verdict.installed.validFrom.toUTCString()
                      : null,
                    // Which pair was judged. The wire probe records the same
                    // fingerprint for the file it read, so an analyser can tell
                    // whether the two samples describe the same certificate
                    // before acting on the verdict.
                    fingerprint256: verdict.installed
                      ? verdict.installed.fingerprint256
                      : null,
                  };

                  // A problem with the files names the file it could not read,
                  // which is an absolute path under the operator's home
                  // directory. The report this ends up in is what an operator
                  // hands to whoever is helping them, so the path stays - it is
                  // what makes the problem actionable - and the name in it does
                  // not.
                  obfuscateOperatorName(
                    installed,
                    scrub,
                    getSampleFreeTextFields('gateway', 'installedCertificate'),
                  );

                  ctx.samples.setServiceInfo('gateway', 'installedCertificate', installed);
                },
              },
              {
                // Read next to the certificate it describes rather than
                // anywhere else in this collection. The helper replaces the
                // certificate and writes this seconds apart, and the rest of
                // the collection takes long enough - there is a call out to the
                // internet in it - that reading them minutes apart would
                // routinely straddle a renewal and report a node that has just
                // succeeded as one that is failing.
                enabled: () => config.get('platform.enable'),
                title: 'Gateway certificate renewal',
                task: async () => {
                  const renewal = renewalRecordRepository.read(config.getName());

                  // Absent and unreadable are kept apart all the way to the
                  // analyser. "Nothing was recorded" is a fair thing to say;
                  // saying it about a file that could not be opened is not.
                  const sample = {
                    state: renewal.state,
                    path: renewal.path,
                    error: renewal.error,
                    ...renewal.record?.toDiagnosticObject(),
                  };

                  // Same treatment as the certificate above: the path is what
                  // makes a problem actionable and stays, the operator's name
                  // in it does not.
                  obfuscateOperatorName(
                    sample,
                    scrub,
                    getSampleFreeTextFields('gateway', 'certificateRenewal'),
                  );

                  ctx.samples.setServiceInfo('gateway', 'certificateRenewal', sample);
                },
              },
              {
                // Every other certificate check reads a file or the provider's API, so a
                // certificate that was renewed on disk but never reached the gateway looks
                // healthy to all of them. This connects to the gateway and records what it
                // actually serves. Doctor is run by an operator on the node, so the gateway's
                // listener is reached at the address it is published on.
                enabled: () => config.get('platform.enable')
                  && config.get('platform.gateway.ssl.provider') !== 'self-signed',
                title: 'Gateway served certificate',
                task: async () => {
                  // The bundle is read beside the probe rather than at analysis time: the rest
                  // of the sample collection takes long enough that the two would routinely be
                  // read from either side of a renewal and reported as a mismatch.
                  const result = await probeGatewayCertificate(config, homeDir.joinPath(
                    config.getName(),
                    'platform',
                    'gateway',
                    'ssl',
                    'bundle.crt',
                  ));

                  ctx.samples.setServiceInfo('gateway', 'servedCertificate', result);
                },
              },
              {
                // Both obtainable providers reach this node on port 80 to prove it controls
                // its address before issuing: Let's Encrypt over ACME, ZeroSSL over its own
                // verification server. A self-signed or operator-supplied certificate is
                // never validated, so the port means nothing for those.
                enabled: () => config.get('platform.enable')
                  && ['zerossl', 'letsencrypt'].includes(config.get('platform.gateway.ssl.provider')),
                title: 'Certificate validation port',
                task: async () => {
                  const response = await providers.mnowatch.checkPortStatus(80, config.get('externalIp'))
                    .catch((e) => e.toString());

                  ctx.samples.setServiceInfo('gateway', 'validationHttpPort', response);
                },
              },
              {
                title: 'Core P2P port',
                task: async () => {
                  const port = config.get('core.p2p.port');
                  const response = await providers.mnowatch.checkPortStatus(port, config.get('externalIp'))
                    .catch((e) => e.toString());

                  ctx.samples.setServiceInfo('core', 'p2pPort', response);
                },
              },
              {
                title: 'Gateway HTTP port',
                enabled: () => config.get('platform.enable'),
                task: async () => {
                  const port = config.get('platform.gateway.listeners.dapiAndDrive.port');
                  const response = await providers.mnowatch.checkPortStatus(port, config.get('externalIp'))
                    .catch((e) => e.toString());

                  ctx.samples.setServiceInfo('gateway', 'httpPort', response);
                },
              },
              {
                title: 'Tenderdash P2P port',
                task: async () => {
                  const port = config.get('platform.drive.tenderdash.p2p.port');
                  const response = await providers.mnowatch.checkPortStatus(port, config.get('externalIp'))
                    .catch((e) => e.toString());

                  ctx.samples.setServiceInfo('drive_tenderdash', 'p2pPort', response);
                },
              },
            ]);
          },
        },
        {
          title: 'Core status',
          task: async (ctx) => {
            const rpcClient = createRpcClient({
              port: config.get('core.rpc.port'),
              user: 'dashmate',
              pass: config.get('core.rpc.users.dashmate.password'),
              host: await getConnectionHost(config, 'core', 'core.rpc.host'),
            });

            const coreCalls = [
              rpcClient.getBestChainLock(),
              rpcClient.quorum('listextended'),
              rpcClient.getBlockchainInfo(),
              rpcClient.getPeerInfo(),
              rpcClient.mnsync('status'),
            ];

            if (config.get('core.masternode.enable')) {
              coreCalls.push(rpcClient.masternode('status'));
            }

            const [
              getBestChainLock,
              quorums,
              getBlockchainInfo,
              getPeerInfo,
              masternodeSyncStatus,
              masternodeStatus,
            ] = (await Promise.allSettled(coreCalls))
              .map((e) => e.value?.result || e.reason);

            ctx.samples.setServiceInfo('core', 'bestChainLock', getBestChainLock);
            ctx.samples.setServiceInfo('core', 'quorums', quorums);
            ctx.samples.setServiceInfo('core', 'blockchainInfo', getBlockchainInfo);
            ctx.samples.setServiceInfo('core', 'peerInfo', getPeerInfo);
            ctx.samples.setServiceInfo('core', 'masternodeStatus', masternodeStatus);
            ctx.samples.setServiceInfo('core', 'masternodeSyncStatus', masternodeSyncStatus);
          },
        },
        {
          title: 'Tenderdash status',
          enabled: () => config.get('platform.enable'),
          task: async (ctx) => {
            const tenderdashRPCClient = createTenderdashRpcClient({
              host: config.get('platform.drive.tenderdash.rpc.host'),
              port: config.get('platform.drive.tenderdash.rpc.port'),
            });

            // Tenderdash requires to pass all params, so we use basic fetch
            async function fetchValidators() {
              const url = `http://${config.get('platform.drive.tenderdash.rpc.host')}:${config.get('platform.drive.tenderdash.rpc.port')}/validators?request_quorum_info=true`;
              const response = await fetch(url, 'GET');
              return response.json();
            }

            const [
              status,
              genesis,
              peers,
              abciInfo,
              consensusState,
              validators,
            ] = await Promise.allSettled([
              tenderdashRPCClient.request('status', []),
              tenderdashRPCClient.request('genesis', []),
              tenderdashRPCClient.request('net_info', []),
              tenderdashRPCClient.request('abci_info', []),
              tenderdashRPCClient.request('dump_consensus_state', []),
              fetchValidators(),
            ]);

            ctx.samples.setServiceInfo('drive_tenderdash', 'status', status);
            ctx.samples.setServiceInfo('drive_tenderdash', 'validators', validators);
            ctx.samples.setServiceInfo('drive_tenderdash', 'genesis', genesis);
            ctx.samples.setServiceInfo('drive_tenderdash', 'peers', peers);
            ctx.samples.setServiceInfo('drive_tenderdash', 'abciInfo', abciInfo);
            ctx.samples.setServiceInfo('drive_tenderdash', 'consensusState', consensusState);
          },
        },
        {
          title: 'Metrics',
          enabled: () => config.get('platform.enable'),
          task: async (ctx, task) => {
            if (config.get('platform.drive.tenderdash.metrics.enabled')) {
              // eslint-disable-next-line no-param-reassign
              task.output = 'Reading Tenderdash metrics';

              const url = `http://${config.get('platform.drive.tenderdash.rpc.host')}:${config.get('platform.drive.tenderdash.rpc.port')}/metrics`;

              const result = await fetchTextOrError(url);

              ctx.samples.setServiceInfo('drive_tenderdash', 'metrics', result);
            }

            if (config.get('platform.drive.abci.metrics.enabled')) {
              // eslint-disable-next-line no-param-reassign
              task.output = 'Reading Drive metrics';

              const url = `http://${config.get('platform.drive.abci.metrics.host')}:${config.get('platform.drive.abci.metrics.port')}/metrics`;

              const result = await fetchTextOrError(url);

              ctx.samples.setServiceInfo('drive_abci', 'metrics', result);
            }

            if (config.get('platform.gateway.metrics.enabled')) {
              // eslint-disable-next-line no-param-reassign
              task.output = 'Reading Gateway metrics';

              const url = `http://${config.get('platform.gateway.metrics.host')}:${config.get('platform.gateway.metrics.port')}/metrics`;

              const result = await fetchTextOrError(url);

              ctx.samples.setServiceInfo('gateway', 'metrics', result);
            }
          },
        },
        {
          title: 'Docker containers info',
          task: async (ctx) => {
            const imageState = dockerCompose.imageState?.(config);
            const services = await getServiceList(config, { pins: imageState?.pins });
            const counts = imageState && Object.keys(imageState.pins).length
              ? await dockerCompose.getServiceReplicas(config).catch(() => ({})) : {};

            await Promise.all(
              services.map(async (service) => {
                const [replicas, logs] = (await Promise.allSettled([
                  dockerCompose.inspectServiceReplicas(config, service.name),
                  dockerCompose.logs(config, [service.name], { tail: 300000 }),
                ])).map((e) => e.value || e.reason);

                const inspect = Array.isArray(replicas) ? replicas[0] : replicas;
                const containerId = inspect?.Id;
                let dockerStats;
                if (containerId) {
                  dockerStats = await si.dockerContainerStats(containerId);
                }

                redactContainerEnvironment(inspect);

                // What the container's command could carry is scrubbed from
                // its logs too: an image can pass itself credentials the
                // config does not know, and a service can print its own
                // command
                const commandSecrets = Array.isArray(replicas) ? replicas.flatMap(omitContainerCommand) : [];
                const serviceScrub = commandSecrets.length > 0
                  ? createSecretScrubber(config, commandSecrets)
                  : scrub;

                if (logs?.out) {
                  // Hide username & external ip from logs
                  logs.out = hideOperatorNameIn(logs.out, serviceScrub);
                }

                if (logs?.err) {
                  logs.err = hideOperatorNameIn(logs.err, serviceScrub);
                }

                // Hide username & external ip from inspect
                obfuscateOperatorName(inspect, serviceScrub);

                const pin = imageState?.pins[service.name];
                if (pin) {
                  const infos = Array.isArray(replicas) ? replicas : [];
                  const observed = replicaImageState(infos, pin, counts[service.name]);
                  ctx.samples.setServiceInfo(service.name, 'imageVerification', {
                    reference: pin.displayRef,
                    digest: pin.digest,
                    authority: pin.authority,
                    floor: imageState.floors[`${pin.repository}:${pin.version?.split('-')[1]?.split('.')[0] ?? 'final'}`],
                    prepared: pin.imageId,
                    running: observed.runningImageIds[0],
                    ...observed,
                    note: pin.note,
                    allowUnverifiedUnneeded: pin.allowUnverifiedUnneeded,
                  });
                }
                ctx.samples.setServiceInfo(service.name, 'stdOut', logs?.out);
                ctx.samples.setServiceInfo(service.name, 'stdErr', logs?.err);
                ctx.samples.setServiceInfo(service.name, 'dockerInspect', inspect);
                ctx.samples.setServiceInfo(service.name, 'dockerStats', dockerStats);
              }),
            );
          },
        },
      ],
    );
  }

  return collectSamplesTask;
}
