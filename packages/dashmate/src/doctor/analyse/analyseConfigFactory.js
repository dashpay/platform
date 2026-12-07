import chalk from 'chalk';
import { NETWORK_LOCAL, NETWORK_MAINNET } from '../../constants.js';
import { ERRORS as LETSENCRYPT_ERRORS } from '../../ssl/letsencrypt/validateLetsEncryptCertificateFactory.js';
import { ERRORS as ZEROSSL_ERRORS } from '../../ssl/zerossl/validateZeroSslCertificateFactory.js';
import { SEVERITY } from '../Prescription.js';
import Problem from '../Problem.js';
import renderConfigFlag from '../../util/renderConfigFlag.js';
import { DOCS_LINKS } from '../../docsLinks.js';
import { RENEWAL_RECORD_STATES } from '../../ssl/renewalRecord/RenewalRecordRepository.js';
import RenewalRecord from '../../ssl/renewalRecord/RenewalRecord.js';
import deriveRenewalGuidance, { SAFE_ACTION } from '../../ssl/renewalGuidance.js';
import renderObtainCommand from '../../ssl/renderObtainCommand.js';
import isCertificateInUseUsable from './isCertificateInUseUsable.js';
import isReplacementCertificateSaved from './isReplacementCertificateSaved.js';

/**
 * Whether a ZeroSSL certificate can be renewed depends on the operator's plan, which dashmate
 * cannot see, so both routes are offered rather than assuming which one applies.
 *
 * @param {string} cfg - the --config flag of the node being diagnosed
 * @return {string}
 */
function renderLetsEncryptAlternative(cfg) {
  return chalk`Or switch to Let's Encrypt, which issues certificates for IP addresses free
of charge:
  {bold.cyanBright dashmate config set ${cfg} platform.gateway.ssl.provider letsencrypt}
  {bold.cyanBright dashmate config set ${cfg} platform.gateway.ssl.providerConfigs.letsencrypt.email EMAIL}
  {bold.cyanBright dashmate ssl obtain ${cfg}}`;
}

/**
 * What to say instead of a certificate request, when the renewal record forbids
 * one - or nothing, when it does not.
 *
 * The legacy checks below cannot be left to decide this for themselves. They
 * predate the record entirely, and each one ends in its own command.
 *
 * @param {Samples} samples
 * @param {Config} config
 * @return {string|null}
 */
function withheldRequest(samples, config) {
  const sample = samples.getServiceInfo('gateway', 'certificateRenewal');
  const record = sample?.state === RENEWAL_RECORD_STATES.PRESENT
    ? RenewalRecord.fromObject(sample)
    : null;

  // A record left by a provider this node no longer uses says nothing about the
  // one it does. The configuration watcher hands over without clearing it, so
  // without this a stale spent or uncertain record would suppress a request
  // that is now perfectly valid - the renewal-aware analyser already ignores it
  // for exactly that reason, and these two must not disagree.
  // The same two inputs the renewal-aware analyser uses. Without the installed
  // certificate's date, a failure that a newer certificate has already overtaken
  // still counts here - so this analyser would replace a valid repair with stale
  // no-obtain guidance while the other one correctly ignored the same record.
  const applicable = record?.isFailed()
    && record.appliesTo({
      provider: config.get('platform.gateway.ssl.provider'),
      certificateValidFrom: samples.getServiceInfo('gateway', 'installedCertificate')?.validFrom
        ?? null,
    })
    ? record
    : null;

  const guidance = deriveRenewalGuidance({
    record: applicable,
    isRecordUnreadable: sample?.state === RENEWAL_RECORD_STATES.UNREADABLE
      || (sample?.state === RENEWAL_RECORD_STATES.PRESENT && record === null),
    // The same judgements the renewal-aware analyser makes. Assuming a broken
    // certificate here would allow a request on a working one that the other
    // analyser, in the same report, withholds - and so would missing a working
    // certificate that is saved and only waits to be loaded.
    isCertificateUsable: isCertificateInUseUsable(samples),
    isReplacementSaved: isReplacementCertificateSaved(samples),
  });

  // A provider switch forbids these remedies just as firmly as an outright
  // refusal: they ask this provider for another certificate, while the
  // renewal-aware analyser in the same report says this provider will never
  // issue one again. A working certificate left to the automatic retry is not
  // asked about either: the other analyser tells the operator to wait for it.
  if (guidance.safeAction !== SAFE_ACTION.DO_NOT_OBTAIN
    && guidance.safeAction !== SAFE_ACTION.SWITCH_PROVIDER
    && guidance.safeAction !== SAFE_ACTION.WAIT_AFTER_LOCAL_FIX) {
    return null;
  }

  return renderObtainCommand({ configName: config.getName(), guidance });
}

export default function analyseConfigFactory() {
  /**
   * @typedef analyseConfig
   * @param {Samples} samples
   * @return {Problem[]}
   */
  function analyseConfig(samples) {
    const config = samples.getDashmateConfig();

    const problems = [];

    if (config?.get('platform.enable')) {
      // Platform Node ID
      const masternodeStatus = samples.getServiceInfo('core', 'masternodeStatus');
      const platformNodeId = masternodeStatus?.dmnState?.platformNodeID;
      // The ID Tenderdash runs with comes from its key. A report collected by
      // an older dashmate only has the saved ID, which `config set` does not
      // update when the key alone changes.
      // Neither the key nor the saved ID is required by the schema.
      const configuredNodeId = platformNodeId
        && (samples.getServiceInfo('drive_tenderdash', 'nodeIdFromKey')
          ?? config.get('platform.drive.tenderdash.node').id);
      if (platformNodeId && configuredNodeId !== platformNodeId) {
        const problem = new Problem(
          'Platform Node ID doesn\'t match the one found in the ProReg transaction',
          chalk`Please set the correct Node ID and Node Key:
  {bold.cyanBright dashmate config set platform.drive.tenderdash.node.id ID
  dashmate config set platform.drive.tenderdash.node.key KEY}
  Or update the Node ID in the masternode list using a ProServUp transaction`,
          SEVERITY.HIGH,
        );

        problems.push(problem);
      } else if (platformNodeId) {
        const flag = renderConfigFlag(config.getName());

        // A restart only helps when the configured key is known to give the
        // registered ID. Matching on the saved ID alone says nothing about
        // the key, and without a usable one a restarted Tenderdash cannot
        // start again.
        const isKeyVerified = samples.getServiceInfo('drive_tenderdash', 'nodeIdFromKey')
          === platformNodeId;

        // dashmate starts Platform of a masternode only while the saved node
        // ID is the one its key gives, and `config set` of the key alone keeps
        // the old ID.
        const saveNodeId = isKeyVerified
          && config.get('platform.drive.tenderdash.node').id !== platformNodeId
          ? chalk`  {bold.cyanBright dashmate config set platform.drive.tenderdash.node.id ${platformNodeId} ${flag}}`
          : null;

        // Tenderdash loads its key at startup, so a key corrected in the
        // config is not in use until it restarts. The running ID is only known
        // when Tenderdash answered.
        const runningNodeId = samples.getServiceInfo('drive_tenderdash', 'status')
          ?.value?.result?.node_info?.id;

        if (runningNodeId && runningNodeId !== platformNodeId) {
          const restart = chalk`  {bold.cyanBright dashmate restart --platform ${flag}}`;

          const solution = isKeyVerified
            ? [
              'The configured node key matches the registered node ID, but Tenderdash',
              ...(saveNodeId
                ? [
                  'has not loaded it yet. Please save the registered node ID, which dashmate checks',
                  'against the key before it starts Platform, and restart Platform to apply it:',
                  saveNodeId,
                ]
                : ['has not loaded it yet. Please restart Platform to apply it:']),
              restart,
            ].join('\n')
            : chalk`The saved node ID matches the registered one, but no configured node key was
found that gives it. Please check the configured Tenderdash node key first, and set the key
for the registered node ID if it is missing or wrong:
  {bold.cyanBright dashmate config set platform.drive.tenderdash.node.key KEY ${flag}}`;

          const problem = new Problem(
            'Tenderdash is running with a node ID other than the one found in the ProReg transaction',
            solution,
            SEVERITY.HIGH,
          );

          problems.push(problem);
        } else if (saveNodeId) {
          problems.push(new Problem(
            'The saved Platform node ID is not the one the configured node key gives',
            [
              'The configured node key gives the registered node ID, but dashmate refuses to',
              'start or restart Platform until the saved node ID is that one too. Please save it:',
              saveNodeId,
            ].join('\n'),
            SEVERITY.MEDIUM,
          ));
        }
      }

      // SSL certificate
      const ssl = samples.getServiceInfo('gateway', 'ssl');
      if (ssl?.error) {
        switch (ssl.error) {
          case 'disabled':
            if (config.get('network') !== NETWORK_LOCAL) {
              const problem = new Problem(
                'SSL certificates are disabled. Clients won\'t be able to connect securely',
                chalk`Please enable and set up SSL certificates {bold.cyanBright ${DOCS_LINKS.SSL_CERTIFICATES}}`,
                SEVERITY.HIGH,
              );

              problems.push(problem);
            }
            break;
          case 'self-signed':
            if (config.get('network') === NETWORK_MAINNET) {
              const problem = new Problem(
                'Self-signed SSL certificate is used on mainnet. Clients won\'t be able to connect securely',
                chalk`Please use valid SSL certificates {bold.cyanBright ${DOCS_LINKS.SSL_CERTIFICATES}}`,
                SEVERITY.HIGH,
              );

              problems.push(problem);
            }
            break;
          default: {
            // Every command names the node: doctor can be run for any config,
            // and one without --config runs against the default node instead.
            const cfg = renderConfigFlag(config.getName());

            // An entry marked requestsNoCertificate is repaired by a setting or
            // a file, and asks the certificate authority for nothing - so the
            // renewal record, which only decides whether asking is safe, has
            // no say over it. Every other entry ends in a request.
            const fileProblems = {
              // File provider error
              'not-valid': {
                description: 'SSL certificate files are not valid',
                requestsNoCertificate: true,
                solution: chalk`Please make sure the certificate chain contains the actual server certificate at the top of the file, and it corresponds to the private key

Certificate chain file path: {bold.cyanBright ${ssl?.data?.chainFilePath}}
Private key file path: {bold.cyanBright ${ssl?.data?.privateFilePath}}`,
              },
              // File provider error
              'not-exist': {
                description: 'SSL certificate files are not found',
                requestsNoCertificate: true,
                solution: chalk`Please get an SSL certificate and place the certificate files in the correct location.

Certificate chain file path: {bold.cyanBright ${ssl?.data?.chainFilePath}}
Private key file path: {bold.cyanBright ${ssl?.data?.privateFilePath}}

Or use ZeroSSL ${DOCS_LINKS.SSL_CERTIFICATES}`,
              },
            };

            const zeroSslProblems = {
              [ZEROSSL_ERRORS.API_KEY_IS_NOT_SET]: {
                description: 'ZeroSSL API key is not set.',
                requestsNoCertificate: true,
                solution: chalk`Please obtain your API key from {underline.cyanBright https://app.zerossl.com/developer}
And then update your configuration with {bold.cyanBright dashmate config set ${cfg} platform.gateway.ssl.providerConfigs.zerossl.apiKey [KEY]}`,
              },
              [ZEROSSL_ERRORS.EXTERNAL_IP_IS_NOT_SET]: {
                description: 'External IP is not set.',
                requestsNoCertificate: true,
                solution: chalk`Please update your configuration to include your external IP using {bold.cyanBright dashmate config set ${cfg} externalIp [IP]}`,
              },
              [ZEROSSL_ERRORS.CERTIFICATE_ID_IS_NOT_SET]: {
                description: 'ZeroSSL certificate is not configured',
                solution: chalk`Please run {bold.cyanBright dashmate ssl obtain ${cfg}} to get a new certificate`,
              },
              [ZEROSSL_ERRORS.PRIVATE_KEY_IS_NOT_PRESENT]: {
                description: chalk`ZeroSSL private key file ${ssl?.data?.privateKeyFilePath} is missing or cannot be loaded.`,
                solution: chalk`Please regenerate the certificate using {bold.cyanBright dashmate ssl obtain ${cfg} --force}
and revoke the previous certificate in the ZeroSSL dashboard`,
              },
              [ZEROSSL_ERRORS.EXTERNAL_IP_MISMATCH]: {
                description: chalk`ZeroSSL IP ${ssl?.data?.certificate?.common_name} does not match external IP ${ssl?.data?.externalIp}.`,
                solution: chalk`Please regenerate the certificate using {bold.cyanBright dashmate ssl obtain ${cfg} --force}
            and revoke the previous certificate in the ZeroSSL dashboard`,
              },
              [ZEROSSL_ERRORS.CSR_FILE_IS_NOT_PRESENT]: {
                description: chalk`ZeroSSL certificate request file ${ssl?.data?.csrFilePath} is missing or cannot be used.
This makes auto-renewal impossible.`,
                solution: chalk`If you need auto renew, please regenerate the certificate using {bold.cyanBright dashmate ssl obtain ${cfg} --force}
and revoke the previous certificate in the ZeroSSL dashboard`,
              },
              [ZEROSSL_ERRORS.CERTIFICATE_EXPIRES_SOON]: {
                description: chalk`ZeroSSL certificate expires at ${ssl?.data?.certificate?.expires}.`,
                solution: chalk`Please run {bold.cyanBright dashmate ssl obtain ${cfg}} to get a new one, which needs an
available certificate on your ZeroSSL plan.

${renderLetsEncryptAlternative(cfg)}`,
              },
              [ZEROSSL_ERRORS.CERTIFICATE_IS_NOT_VALIDATED]: {
                description: chalk`ZeroSSL certificate is not approved.`,
                solution: chalk`Please run {bold.cyanBright dashmate ssl obtain ${cfg}} to confirm certificate`,
              },
              [ZEROSSL_ERRORS.CERTIFICATE_IS_NOT_VALID]: {
                description: chalk`ZeroSSL certificate is not valid.`,
                solution: chalk`Please run {bold.cyanBright dashmate ssl obtain ${cfg}} to get a new one.

${renderLetsEncryptAlternative(cfg)}`,
              },
              [ZEROSSL_ERRORS.ZERO_SSL_API_ERROR]: {
                // ZeroSSL's own wording is the most accurate account of what went wrong - it
                // names an exhausted certificate limit, an unpaid invoice or a rejected key
                // directly. The fallback keeps the problem reported when it sends none, since
                // an empty description would otherwise drop it silently.
                description: ssl?.data?.error?.message
                  ? chalk`ZeroSSL rejected the request: ${ssl.data.error.message}`
                  : chalk`The ZeroSSL API could not be reached, so the certificate cannot be checked or renewed.`,
                solution: chalk`If this is something you can resolve with ZeroSSL, such as an expired plan or a
rejected API key, fix it there and run {bold.cyanBright dashmate ssl obtain ${cfg}}.

${renderLetsEncryptAlternative(cfg)}`,
              },
            };

            const letsEncryptProblems = {
              [LETSENCRYPT_ERRORS.EXTERNAL_IP_IS_NOT_SET]: {
                description: 'External IP is not set.',
                requestsNoCertificate: true,
                solution: chalk`Please update your configuration to include your external IP using {bold.cyanBright dashmate config set ${cfg} externalIp [IP]}`,
              },
              [LETSENCRYPT_ERRORS.CERTIFICATE_NOT_FOUND]: {
                description: 'Let\'s Encrypt certificate is not configured',
                solution: chalk`Please run {bold.cyanBright dashmate ssl obtain ${cfg} --provider=letsencrypt} to get a new certificate`,
              },
              [LETSENCRYPT_ERRORS.PRIVATE_KEY_NOT_FOUND]: {
                description: chalk`Let's Encrypt private key file not found.`,
                solution: chalk`Please regenerate the certificate using {bold.cyanBright dashmate ssl obtain ${cfg} --provider=letsencrypt --force}`,
              },
              [LETSENCRYPT_ERRORS.CERTIFICATE_IP_MISMATCH]: {
                description: chalk`Let's Encrypt certificate does not match external IP ${ssl?.data?.externalIp}.`,
                solution: chalk`Please regenerate the certificate using {bold.cyanBright dashmate ssl obtain ${cfg} --provider=letsencrypt --force}`,
              },
              [LETSENCRYPT_ERRORS.CERTIFICATE_EXPIRES_SOON]: {
                description: chalk`Let's Encrypt certificate expires at ${ssl?.data?.certificate?.expires}.`,
                solution: chalk`Please run {bold.cyanBright dashmate ssl obtain ${cfg} --provider=letsencrypt} to renew`,
              },
              // Never a restart. This fires because the issued certificate was not
              // copied to where the gateway loads from, so a restart makes the gateway
              // re-read the copy it already has - the out-of-date one. On a node still
              // serving a valid certificate that is what takes it off the network.
              [LETSENCRYPT_ERRORS.CERTIFICATE_NOT_INSTALLED]: {
                description: chalk`A renewed Let's Encrypt certificate has not been installed for the gateway.`,
                solution: chalk`The issued certificate was never copied to where the gateway loads
from. Install it - no restart needed:
{bold.cyanBright dashmate ssl obtain ${cfg} --provider=letsencrypt}

Do not restart Platform. That reloads the out-of-date copy and may throw away
a working certificate.`,
              },
              [LETSENCRYPT_ERRORS.CERTIFICATE_NOT_VALID]: {
                description: chalk`Let's Encrypt certificate is not valid.`,
                solution: chalk`Please run {bold.cyanBright dashmate ssl obtain ${cfg} --provider=letsencrypt --force} to get a new one.`,
              },
            };

            // Both providers report some errors under the same name, so only the
            // configured provider's messages are considered. Otherwise one provider's
            // message would describe a problem found by the other one.
            const providerProblems = config.get('platform.gateway.ssl.provider') === 'letsencrypt'
              ? letsEncryptProblems
              : zeroSslProblems;

            const {
              description,
              solution,
              severity = SEVERITY.HIGH,
              requestsNoCertificate = false,
            } = {
              ...fileProblems,
              ...providerProblems,
            }[ssl.error] ?? {};

            if (description) {
              // These checks predate the renewal record and most end in their
              // own request. They run before the renewal-aware analyser in the
              // same report, so a node whose recorded cause forbids asking
              // again would read "do not obtain" from one and a runnable
              // command from the other - and follow the command. A repair that
              // is not a request is kept: replacing it would leave the node
              // without the one step that fixes it.
              const problem = new Problem(
                description,
                (requestsNoCertificate ? null : withheldRequest(samples, config)) ?? solution,
                severity,
              );

              problems.push(problem);
            }
            break;
          }
        }
      }

      // Gateway TLS private key permissions
      const sslPrivateKeyMode = samples.getServiceInfo('gateway', 'sslPrivateKeyMode');

      // eslint-disable-next-line no-bitwise
      if (typeof sslPrivateKeyMode === 'number' && (sslPrivateKeyMode & 0o077) !== 0) {
        const problem = new Problem(
          `Gateway TLS private key is accessible to other users on this host (mode ${sslPrivateKeyMode.toString(8)}, expected 600)`,
          chalk`Please make the private key accessible only to its owner:
  {bold.cyanBright chmod 600 ~/.dashmate/${config.getName()}/platform/gateway/ssl/private.key}
Use your dashmate home directory if it is not the default one`,
          SEVERITY.HIGH,
        );

        problems.push(problem);
      }

      if (samples?.getDashmateConfig()?.get('network') !== NETWORK_LOCAL) {
        // Core P2P port
        const coreP2pPort = samples.getServiceInfo('core', 'p2pPort');
        if (coreP2pPort && coreP2pPort !== 'OPEN') {
          const port = config.get('core.p2p.port');
          const externalIp = config.get('externalIp');

          let solution = chalk`Please ensure that port ${port} on your public IP address ${externalIp} is open
for incoming connections. You may need to configure your firewall to
ensure this port is accessible from the public internet. If you are using
Network Address Translation (NAT), please enable port forwarding for port 80
and all Dash service ports listed above.`;
          if (externalIp) {
            solution = chalk`Please ensure your configured IP address ${externalIp} is your public IP.
You can change it using {bold.cyanBright dashmate config set externalIp [IP]}.
Also, ensure that port ${port} on your public IP address is open
for incoming connections. You may need to configure your firewall to
ensure this port is accessible from the public internet. If you are using
Network Address Translation (NAT), please enable port forwarding for port 80
and all Dash service ports listed above.`;
          }

          const problem = new Problem(
            'Core P2P port is unavailable for incoming connections.',
            solution,
            SEVERITY.HIGH,
          );

          problems.push(problem);
        }

        // Gateway HTTP port
        const gatewayHttpPort = samples.getServiceInfo('gateway', 'httpPort');
        if (gatewayHttpPort && gatewayHttpPort !== 'OPEN') {
          const port = config.get('platform.gateway.listeners.dapiAndDrive.port');
          const externalIp = config.get('externalIp');

          let solution = chalk`Please ensure that port ${port} on your public IP address ${externalIp} is open
for incoming connections. You may need to configure your firewall to
ensure this port is accessible from the public internet. If you are using
Network Address Translation (NAT), please enable port forwarding for port 80
and all Dash service ports listed above.`;
          if (externalIp) {
            solution = chalk`Please ensure your configured IP address ${externalIp} is your public IP.
You can change it using {bold.cyanBright dashmate config set externalIp [IP]}.
Also, ensure that port ${port} on your public IP address is open
for incoming connections. You may need to configure your firewall to
ensure this port is accessible from the public internet. If you are using
Network Address Translation (NAT), please enable port forwarding for port 80
and all Dash service ports listed above.`;
          }

          const problem = new Problem(
            'Gateway HTTP port is unavailable for incoming connections.',
            solution,
            SEVERITY.HIGH,
          );

          problems.push(problem);
        }

        // Tenderdash P2P port
        const tenderdashP2pPort = samples.getServiceInfo('drive_tenderdash', 'p2pPort');
        if (tenderdashP2pPort && tenderdashP2pPort !== 'OPEN') {
          const port = config.get('platform.drive.tenderdash.p2p.port');
          const externalIp = config.get('externalIp');

          let solution = chalk`Please ensure that port ${port} on your public IP address ${externalIp} is open
for incoming connections. You may need to configure your firewall to
ensure this port is accessible from the public internet. If you are using
Network Address Translation (NAT), please enable port forwarding for port 80
and all Dash service ports listed above.`;
          if (externalIp) {
            solution = chalk`Please ensure your configured IP address ${externalIp} is your public IP.
You can change it using {bold.cyanBright dashmate config set externalIp [IP]}.
Also, ensure that port ${port} on your public IP address is open
for incoming connections. You may need to configure your firewall to
ensure this port is accessible from the public internet. If you are using
Network Address Translation (NAT), please enable port forwarding for port 80
and all Dash service ports listed above.`;
          }

          const problem = new Problem(
            'Tenderdash P2P port is unavailable for incoming connections.',
            solution,
            SEVERITY.HIGH,
          );

          problems.push(problem);
        }
      }
    }

    return problems;
  }

  return analyseConfig;
}
