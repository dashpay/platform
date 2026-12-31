import withAbort from '../util/withAbort.js';
import renderCertificateGuidance from './renderCertificateGuidance.js';
import { RENEWAL_RECORD_STATES } from './renewalRecord/RenewalRecordRepository.js';
import deriveRenewalGuidance from './renewalGuidance.js';
import { CERTIFICATE_REASONS } from './checkGatewayCertificateFactory.js';
import readNodeState, { NODE_STATE } from './readNodeState.js';

/**
 * Everything the certificate check needs to say to an operator, kept out of the
 * update command itself.
 *
 * The certificate work is a mitigation that rides along with `dashmate update`
 * rather than part of updating a node, so it lives here and the command calls
 * into it. Removing the mitigation later should be deleting this file and its
 * call sites, not unpicking it from the update flow.
 */

/**
 * One machine-readable line about the certificate, on stderr.
 *
 * Kept off stdout because that stream is the command's own output and, under
 * JSON format, has to stay exactly one parseable document.
 *
 * @param {Object} verdict
 * @param {Config} config
 * @param {Object} [extra] - merged in, for fields only one caller has
 */
export function writeDiagnostics(verdict, config, extra = {}) {
  process.stderr.write(`${JSON.stringify({
    status: verdict.status,
    reasons: verdict.reasons.map(({ code }) => code),
    warnings: verdict.warnings.map(({ code }) => code),
    // What could not be established is as decisive as what failed: a check
    // that never ran is invisible to an unattended operator otherwise.
    skipped: verdict.skipped ?? [],
    provider: verdict.provider,
    config: config.getName(),
    expiresAt: verdict.installed ? verdict.installed.validTo.toISOString() : null,
    ...extra,
  })}\n`);
}

/**
 * The remediation an operator reads when the certificate did not pass.
 *
 * @param {Object} options
 * @param {Config} options.config
 * @param {Object} options.verdict
 * @param {Object} options.dockerCompose
 * @param {getConfigProfiles} options.getConfigProfiles
 * @param {function(): Promise<string|null>} [options.readOlderHelper] - the
 *   dashmate the running helper came from, when it is older than this one
 * @param {RenewalRecordRepository} options.renewalRecordRepository
 * @param {Object|null} options.pull
 * @param {boolean} [options.obtainAttemptFailed]
 * @return {Promise<void>}
 */
export async function reportUnresolved({
  config,
  verdict,
  dockerCompose,
  getConfigProfiles,
  readOlderHelper = null,
  renewalRecordRepository,
  pull,
  obtainAttemptFailed = false,
  signal,
}) {
  // Left null when it cannot be established. Docker being unavailable, or this
  // caller not being permitted to ask it, says nothing about whether the node
  // is up - and the guidance says nothing about it either rather than
  // defaulting to stopped, which would tell an operator with a running node the
  // opposite of the truth. Read node-wide rather than from the gateway alone:
  // a gateway down beside a running Core is recovered by a different command
  // from a node that is stopped.
  let nodeState = null;
  try {
    nodeState = await withAbort(signal, () => readNodeState(
      config,
      { dockerCompose, getConfigProfiles, signal },
    ));
  } catch {
    // An expired probe says nothing about the certificate either, so the
    // verdict stands.
  }

  // Asked only for a gateway stopped beside a running Core, the one state
  // whose command depends on it: with the helper on an earlier dashmate,
  // starting Platform alone would recreate the helper ahead of Core.
  const isGatewayStoppedBesideCore = nodeState === NODE_STATE.PLATFORM_STOPPED
    || nodeState === NODE_STATE.GATEWAY_STOPPED;
  // Bounded by the same signal as the node-state probe; a helper read that
  // outlasts it leaves the guidance silent about the helper.
  let isHelperOutdated = false;
  if (isGatewayStoppedBesideCore && readOlderHelper !== null) {
    try {
      isHelperOutdated = await withAbort(signal, readOlderHelper) !== null;
    } catch (error) {
      if (!signal?.aborted) {
        throw error;
      }
    }
  }

  // Read through the same module the doctor's sample uses, so both surfaces
  // apply one definition of which record still describes this node - a record
  // left by a previous provider, or one an installed certificate has already
  // outlived, is not this node's current state on either.
  //
  // Only the cause is taken from it. The excerpt the helper stored is never
  // rendered here: nothing on this path masks the operator's identity the way
  // a collected report does.
  const { state, record } = renewalRecordRepository.read(config.getName());
  const isManaged = config.get('platform.gateway.ssl.enabled') === true;

  const applicable = state === RENEWAL_RECORD_STATES.PRESENT
    && isManaged
    && record.isFailed()
    && record.appliesTo({
      provider: config.get('platform.gateway.ssl.provider'),
      certificateValidFrom: verdict.installed ? verdict.installed.validFrom : null,
    })
    ? record
    : null;

  // Derived once, by the same function the doctor uses. Both surfaces reached
  // their own conclusion from the raw record before, and drifted apart three
  // times about whether a command was safe to print.
  const renewal = deriveRenewalGuidance({
    record: applicable,
    // A record that exists and cannot be read may be the one that says an
    // issuance is outstanding, so nothing may be spent on the strength of it.
    isRecordUnreadable: isManaged && state === RENEWAL_RECORD_STATES.UNREADABLE,
    hasNoExternalIp: verdict.reasons
      .some(({ code }) => code === CERTIFICATE_REASONS.NO_EXTERNAL_IP),
    // This surface only speaks when the certificate did not pass, so waiting
    // for the next automatic attempt is never affordable here.
    isCertificateUsable: false,
  });

  process.stderr.write(renderCertificateGuidance({
    config,
    verdict,
    nodeState,
    isHelperOutdated,
    pull,
    obtainAttemptFailed,
    renewal,
  }));
}
