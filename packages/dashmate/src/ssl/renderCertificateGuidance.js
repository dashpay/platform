import { SSL_PROVIDERS } from '../constants.js';
import renderConfigFlag from '../util/renderConfigFlag.js';
import {
  CERTIFICATE_REASONS, gatewayCannotLoadCertificate, requiresReplacement,
} from './checkGatewayCertificateFactory.js';
import deriveRenewalGuidance, { ISSUANCE_STATUS, SAFE_ACTION } from './renewalGuidance.js';
import renderObtainCommand from './renderObtainCommand.js';
import renderGatewayRestartCommand, { renderGatewayStartCommand } from './renderGatewayRestartCommand.js';
import { NODE_STATE } from './readNodeState.js';
import { RENEWAL_FAILURE_CODES } from './renewal-failure.js';

/**
 * How the run went for the images, said only as far as it was observed.
 *
 * A registry outage plus a bad certificate must not report that patches were
 * fetched. `updateNode` resolves a failed pull as an `error` row rather than
 * rejecting, so a run can succeed as a whole and still have delivered nothing.
 *
 * A null pull means none was attempted - the read-only preflight - and the
 * opening then says nothing about images at all, rather than reporting a
 * failure that never happened.
 *
 * The interrupted switch is the one state where the certificate itself is
 * sound - lego installed it and only the saved provider still disagrees - so
 * calling it invalid would send an operator hunting a certificate problem that
 * is not there.
 *
 * @param {{ok: boolean, failed: number, total: number}|null} pull
 * @param {boolean} isSwitchIncomplete
 * @return {string}
 */
function renderOpening(pull, isSwitchIncomplete) {
  const subject = isSwitchIncomplete
    ? "this node's certificate setup is unfinished"
    : "this node's TLS certificate is not valid";
  const sentence = subject.charAt(0).toUpperCase() + subject.slice(1);

  if (pull === null || pull === undefined) {
    return `  ${sentence}.`;
  }

  if (!pull.ok) {
    return `  Images could not be pulled, and ${subject}.`;
  }

  const pulled = pull.failed > 0
    ? `Images pulled, ${pull.failed} of ${pull.total} failed - see the table above.`
    : 'Images pulled.';

  return `  ${pulled} ${sentence}.`;
}

/**
 * @param {Object} verdict
 * @return {string}
 */
function renderObservation(verdict) {
  const [first] = verdict.reasons;

  return first ? first.message : 'the installed certificate is not usable';
}

/**
 * Why a free ZeroSSL account stops working, and why it is not the operator's
 * mistake.
 *
 * @return {string}
 */
function renderZeroSslExplanation(renewal) {
  // Once ZeroSSL has actually said so, this stops being background about how
  // the free tier works and becomes what happened to this node.
  // Only where ZeroSSL actually said so. Printed against an unrelated failure
  // - an unreachable API, an interrupted renewal - it reads as the diagnosis
  // and sends an operator to switch provider over something transient.
  if (renewal?.code === 'PROVIDER_PLAN_REQUIRED') {
    return `  This node uses ZeroSSL, and ${renewal.cause}.
`;
  }

  if (renewal?.code === 'QUOTA_EXHAUSTED') {
    return `  This node uses ZeroSSL, and its free account has used all three of its
  certificates - so ZeroSSL will not issue another one.
`;
  }

  if (renewal?.cause) {
    return `  This node uses ZeroSSL. Renewal is failing: ${renewal.cause}.
`;
  }

  return `  This node uses ZeroSSL. A free ZeroSSL account allows three certificates in
  total, so renewals stop working after about 270 days.
`;
}

/**
 * Port 80 is a permanent standing requirement, and the consequence of losing it
 * is the thing operators have to hear. Phrasing it as "every few days when the
 * certificate renews" reads as a maintenance window that can be scheduled
 * around, which is how the requirement gets lost.
 *
 * @return {string}
 */
function renderPortEightyPermanence() {
  return `  Keep inbound port 80 reachable from the internet permanently, for
  certificate reissue. Nothing will warn you if it lapses.
`;
}

/**
 * The interrupted-switch case needs no certificate work at all - the pair is
 * already installed - so it gets the one command that finishes the job rather
 * than the whole port-80 argument.
 *
 * @param {Config} config
 * @param {string} cfg
 * @param {string} loadCommand - the command that has the gateway load the
 *   pair in the state the node is in
 * @return {string}
 */
function renderSwitchIncompleteGuidance(config, cfg, loadCommand) {
  return `  A Let's Encrypt certificate is installed, but the configuration still says
  ${config.get('platform.gateway.ssl.provider')}. Nothing needs to be obtained - save the setting,
  then load the certificate that is already there:

      dashmate config set ${cfg} platform.gateway.ssl.provider letsencrypt
      ${loadCommand}
`;
}

/**
 * Already on Let's Encrypt and already broken. No provider switch is offered
 * because there is nothing to switch to - Let's Encrypt is the only authority
 * that issues IP-address certificates over ACME.
 *
 * Port 80 is named as the prime suspect rather than the cause: half the nodes
 * measured in this state have port 80 demonstrably open and stopped renewing
 * regardless.
 *
 * @param {string} cfg
 * @return {string}
 */
function renderLetsEncryptDiagnosis(cfg, renewal) {
  // Only a guess while nothing recorded what happened. With a record there is
  // no reason to name a likely cause, and no reason to send an operator to a
  // log stream that a container recreation may already have discarded.
  if (renewal?.cause) {
    return `  This node already uses Let's Encrypt, so there is no provider to switch to.
  Renewal is failing: ${renewal.cause}.
`;
  }

  return `  This node already uses Let's Encrypt, so there is no provider to switch to.
  Inbound port 80 is the most common cause. Check the renewal logs:

      dashmate logs ${cfg} dashmate_helper
`;
}

/**
 * Without an address there is nothing to put in a certificate, and the obtain
 * command refuses to start - so prescribing it here would hand an operator a
 * command that cannot work. The address is the repair; the certificate follows
 * once one exists.
 *
 * @param {string} cfg
 * @return {string}
 */
function renderNoExternalIpGuidance(cfg, mayObtain, configName, guidance) {
  // The address is required either way. The request that follows it is not
  // exempt from the decision every other request goes through - an issuance
  // already outstanding is still outstanding once the address is set.
  const request = mayObtain
    ? `      ${renderObtainCommand({ configName, guidance })}\n`
    : '';

  return `  To fix it, tell dashmate this node's public address${mayObtain ? `, then get a
  certificate for it` : ''}:

      dashmate config set ${cfg} externalIp <your-public-ip>
${request}`;
}

/**
 * @param {string} cfg
 * @param {Object} renewal
 * @return {string}
 */
function renderWithheldObtain(cfg, renewal) {
  if (renewal.issuanceStatus === ISSUANCE_STATUS.SPENT) {
    return `  A certificate was issued and could not be saved, so it is already spent
  against this node's limit and asking again spends another. Check free space
  and permissions where dashmate saves certificates first:

      dashmate doctor ${cfg}
`;
  }

  // Not the same claim. dashmate does not know whether a certificate exists,
  // and saying one could not be saved would assert something it cannot.
  if (renewal.issuanceStatus === ISSUANCE_STATUS.UNCERTAIN) {
    return `  An earlier attempt may already have been issued a certificate without dashmate
  seeing it, so asking again could spend a second one. Check whether one
  arrived first:

      dashmate doctor ${cfg}
`;
  }

  // Refused before an issuance task existed, so nothing was asked of the
  // authority. Withheld only while the certificate still works: a request
  // repairs nothing about the helper, which renews by itself once the node
  // runs the newer dashmate.
  if (renewal.code === RENEWAL_FAILURE_CODES.HELPER_OUTDATED) {
    return `  On its last attempt the dashmate helper refused to save over the newer
  configuration before it asked for a certificate, so none was requested. It
  renews by itself once the node runs the newer dashmate. Check:

      dashmate doctor ${cfg}
`;
  }

  return `  Do not obtain a certificate right now - it would not succeed, and each
  attempt counts against this node's limits. Check again once the cause above
  has cleared:

      dashmate doctor ${cfg}
`;
}

/**
 * @param {string} cfg
 * @param {boolean} isAlreadyLetsEncrypt
 * @param {Object} verdict - decides whether the certificate can be reinstated
 * @return {string}
 */
function renderFix(cfg, isAlreadyLetsEncrypt, verdict, configName, guidance) {
  // A node already on Let's Encrypt has nothing to switch to, so the heading
  // that offers a switch would contradict the diagnosis above it.
  const heading = isAlreadyLetsEncrypt
    ? "  To fix it, get a new certificate from Let's Encrypt."
    : "  To fix it, switch to Let's Encrypt. Certificates are free.";

  return `${heading}

  This needs inbound port 80 reachable from the internet. Check it first:

      dashmate doctor ${cfg}

  Then:

      ${renderObtainCommand({
    configName, guidance, force: requiresReplacement(verdict),
  })}
`;
}

/**
 * The node still works and renewal comes back around by itself, so a command
 * here spends one of the few failed attempts this node is allowed on a repair
 * that has not been made yet.
 *
 * @param {string} cfg
 * @return {string}
 */
function renderFixLocallyThenWait(cfg) {
  return `  Fix the cause above. dashmate retries by itself, so there is no command to
  run - check it worked afterwards:

      dashmate doctor ${cfg}
`;
}

/**
 * What to say in place of a certificate request the guidance does not allow
 * yet, or null when it allows one.
 *
 * Shared by every update surface that would otherwise print a request, so the
 * expired-certificate report and the working-certificate warning cannot give
 * two different reasons for the same withheld command.
 *
 * @param {string} cfg
 * @param {Object} guidance - derived by deriveRenewalGuidance
 * @return {string|null}
 */
export function renderHeldRequest(cfg, guidance) {
  if (guidance.safeAction === SAFE_ACTION.DO_NOT_OBTAIN) {
    return renderWithheldObtain(cfg, guidance);
  }

  if (guidance.safeAction === SAFE_ACTION.WAIT_AFTER_LOCAL_FIX) {
    return renderFixLocallyThenWait(cfg);
  }

  return null;
}

/**
 * Build the guidance printed after a run whose certificate was not resolved.
 *
 * Written to stderr directly and never handed to oclif's error printer: that
 * printer hard-wraps at 74 columns on a non-TTY stream, which breaks the
 * longest remediation line mid-token into something an operator cannot paste.
 *
 * Every claim is limited to what was observed. The check reads files on disk,
 * so it cannot say what is on the wire, whether clients failed to connect, or
 * what the helper has been doing.
 *
 * @param {Object} options
 * @param {Config} options.config
 * @param {Object} options.verdict
 * @param {string|null} options.nodeState - one of NODE_STATE, or null when it
 *   could not be determined, in which case nothing is said about it
 * @param {boolean} [options.isHelperOutdated] - the running helper is known to
 *   come from an earlier dashmate
 * @param {boolean} [options.obtainAttemptFailed] - an obtain was run and threw
 * @param {{ok: boolean, failed: number, total: number}|null} options.pull
 * @param {Object|null} [options.renewal] - the recorded renewal failure, when
 *   one applies to the certificate this node is using
 * @param {Object} options.renewal - derived once by deriveRenewalGuidance
 * @return {string}
 */
export default function renderCertificateGuidance({
  config,
  verdict,
  nodeState,
  isHelperOutdated = false,
  pull,
  obtainAttemptFailed = false,
  renewal = null,
}) {
  const cfg = renderConfigFlag(config.getName());
  // A caller with nothing recorded still gets a decision, so no branch below
  // has to work out for itself what an absent record means.
  const guidance = renewal ?? deriveRenewalGuidance({
    hasNoExternalIp: verdict.reasons
      .some(({ code }) => code === CERTIFICATE_REASONS.NO_EXTERNAL_IP),
    isCertificateUsable: false,
  });
  const provider = config.get('platform.gateway.ssl.provider');
  // Only when the interrupted switch is the whole problem. The installed pair
  // being the one lego produced says nothing about whether it is still valid,
  // so this state can carry an expired or misaddressed certificate alongside
  // it - and there, saving the setting is not the repair.
  const isSwitchIncomplete = verdict.reasons.length === 1
    && verdict.reasons[0].code === CERTIFICATE_REASONS.SWITCH_INCOMPLETE;

  const blocks = [
    `${renderOpening(pull, isSwitchIncomplete)}

  Node:        ${config.get('network')} (config "${config.getName()}", ${config.get('externalIp') ?? 'no external IP set'})
  Certificate: ${renderObservation(verdict)}
${obtainAttemptFailed
    ? `
  An attempt to obtain a certificate just failed part way through, so what is
  installed may have changed. The status above was read after that attempt.
`
    : ''}`,
  ];

  // Only when the state is known. Docker being unreachable establishes nothing,
  // and telling an operator their running node is stopped is worse than
  // saying nothing.
  const isGatewayLoadable = !gatewayCannotLoadCertificate(verdict);

  if (nodeState === NODE_STATE.STOPPED) {
    // Only when the files themselves are sound. Telling an operator to start a
    // node whose gateway cannot load the pair sends them to a command that
    // fails, at the moment they are already dealing with a broken certificate.
    blocks.push(isGatewayLoadable
      ? `  Your node is stopped. The certificate does not prevent it starting:

      dashmate start ${cfg}
`
      : `  Your node is stopped, and the gateway cannot start until the certificate
  files are repaired.
`);
  }

  // A gateway down beside a running Core is not started by `dashmate start`,
  // which refuses while anything runs, nor by a new certificate, whose signal
  // a stopped gateway never receives. Its own command comes once, after the
  // repair: starting it first would only serve the certificate being replaced.
  const gatewayStart = renderGatewayStartCommand(config, nodeState, { isHelperOutdated });

  if (gatewayStart !== null) {
    blocks.push(isGatewayLoadable
      ? '  The gateway is stopped while Core runs.\n'
      : `  The gateway is stopped while Core runs, and it cannot start until the
  certificate files are repaired.
`);
  }

  if (isSwitchIncomplete) {
    blocks.push(renderSwitchIncompleteGuidance(
      config,
      cfg,
      gatewayStart ?? renderGatewayRestartCommand(config),
    ));
  } else {
    if (provider === SSL_PROVIDERS.ZEROSSL) {
      blocks.push(renderZeroSslExplanation(guidance));
    }

    if (provider === SSL_PROVIDERS.LETSENCRYPT) {
      blocks.push(renderLetsEncryptDiagnosis(cfg, guidance));
    }

    // The address is a prerequisite for every other repair, so it is said
    // first and regardless - the obtain command refuses to start without one.
    if (guidance.prerequisites.includes('EXTERNAL_IP')) {
      blocks.push(renderNoExternalIpGuidance(
        cfg,
        guidance.safeAction !== SAFE_ACTION.DO_NOT_OBTAIN,
        config.getName(),
        guidance,
      ));
    }

    const heldRequest = renderHeldRequest(cfg, guidance);

    if (heldRequest !== null) {
      blocks.push(heldRequest);
    } else if (!guidance.prerequisites.includes('EXTERNAL_IP')) {
      blocks.push(renderFix(
        cfg,
        provider === SSL_PROVIDERS.LETSENCRYPT,
        verdict,
        config.getName(),
        guidance,
      ));
    }

    // Only after a request this guidance offers: installing a certificate
    // signals a running gateway only, so this one has to be started on it.
    // This is not the restart a running node is spared after obtaining - this
    // gateway is not running to be signalled. With the request withheld
    // nothing replaces the certificate, and starting the gateway on the one it
    // has changes nothing for clients.
    if (gatewayStart !== null && heldRequest === null) {
      blocks.push(isHelperOutdated
        ? `  Once a certificate is installed, restart the whole node - its helper still
  runs an earlier dashmate, and starting Platform alone would leave Core on it:

      ${gatewayStart}
`
        : `  Once a certificate is installed, start the gateway:

      ${gatewayStart}
`);
    }

    blocks.push(renderPortEightyPermanence());

    blocks.push(`  Cannot open port 80? There is no other way to get an IP-address
  certificate. Images are pulled either way, so this node is not held back. To
  skip this check for one run:

      dashmate update ${cfg} --skip-certificate-check
`);
  }

  return `\n${blocks.join('\n')}\n`;
}
