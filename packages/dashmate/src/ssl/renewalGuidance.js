import { describeRenewalFailure, REMEDY_CLASS } from './renewal-failure.js';

/**
 * Whether asking the authority for another certificate is safe right now.
 *
 * Derived once and read by every surface. Both operator surfaces previously
 * worked this out for themselves from the raw record, and they drifted apart
 * three times: one would withhold a command while the other printed it, for
 * the same node in the same state. Precedence belongs in one place.
 */
export const SAFE_ACTION = {
  /** Ask for a certificate. Nothing known forbids it. */
  OBTAIN: 'OBTAIN',
  /**
   * Repair something here first, then let renewal come back around on its own.
   * Only while the certificate in use still works - there is time to wait.
   */
  WAIT_AFTER_LOCAL_FIX: 'WAIT_AFTER_LOCAL_FIX',
  /**
   * Repair something here first, then ask for a certificate.
   * The one in use is already unusable, so waiting is a live outage.
   */
  OBTAIN_AFTER_LOCAL_FIX: 'OBTAIN_AFTER_LOCAL_FIX',
  /** This provider will not issue again; the operator picks another. */
  SWITCH_PROVIDER: 'SWITCH_PROVIDER',
  /** Asking again costs something and gains nothing. */
  DO_NOT_OBTAIN: 'DO_NOT_OBTAIN',
};

/**
 * What is known about whether an issuance is already outstanding.
 *
 * Three states, not two. "May have been issued" and "was issued and could not
 * be saved" withhold the same command for different reasons, and telling an
 * operator their certificate could not be saved when dashmate does not know
 * whether one exists is a claim it cannot make.
 */
export const ISSUANCE_STATUS = {
  NONE: 'NONE',
  UNCERTAIN: 'UNCERTAIN',
  SPENT: 'SPENT',
};

/**
 * @param {string} remedy
 * @return {string}
 */
function safeActionForRemedy(remedy, isCertificateUsable) {
  if (remedy === REMEDY_CLASS.DO_NOT_RETRY || remedy === REMEDY_CLASS.SUPPORT) {
    return SAFE_ACTION.DO_NOT_OBTAIN;
  }

  if (remedy === REMEDY_CLASS.SWITCH_PROVIDER) {
    return SAFE_ACTION.SWITCH_PROVIDER;
  }

  // A repair the operator has just made needs checking, and asking the
  // authority is the only way to check it: dashmate cannot test its own
  // inbound port 80, because nothing listens there except during a renewal -
  // which is why an external port scan reads closed on a healthy node.
  //
  // Sending them away for an hour to find out whether it worked is how a node
  // stays broken: they leave, they forget, and the certificate expires. A
  // failed attempt costs one of five hourly validations, of which renewal
  // itself uses one; a successful one is the certificate they were after.
  // Neither is the weekly allowance, which is what the withholding cases
  // above protect.
  if (remedy === REMEDY_CLASS.FIX_LOCALLY) {
    return SAFE_ACTION.OBTAIN_AFTER_LOCAL_FIX;
  }

  // Waiting is only ever advised on a signal this repository raised itself,
  // and it stays conditional: once the certificate in use has stopped working,
  // an hour of waiting is a live outage.
  if (remedy === REMEDY_CLASS.WAIT) {
    return isCertificateUsable
      ? SAFE_ACTION.WAIT_AFTER_LOCAL_FIX
      : SAFE_ACTION.OBTAIN_AFTER_LOCAL_FIX;
  }

  // Nothing is owed, so asking is safe; while the certificate works there is no
  // reason to, because a request repairs nothing about the helper. Once it has
  // stopped working the request comes first, as a plain one: the outdated
  // helper retries every hour and refuses every time, so nothing may suggest
  // that leaving it repairs anything.
  if (remedy === REMEDY_CLASS.REPLACE_HELPER) {
    return isCertificateUsable ? SAFE_ACTION.DO_NOT_OBTAIN : SAFE_ACTION.OBTAIN;
  }

  return SAFE_ACTION.OBTAIN;
}

/**
 * Everything an operator surface needs to say, decided once.
 *
 * @param {Object} options
 * @param {RenewalRecord|null} options.record - applicable and failed, or null
 * @param {boolean} [options.isRecordUnreadable] - a record exists and could not
 *   be read, so nothing about issuance can be established either way
 * @param {boolean} [options.hasNoExternalIp] - nothing can be issued without an
 *   address, so this outranks every other prerequisite
 * @param {boolean} [options.isCertificateUsable] - whether the node still has a
 *   working certificate, which decides whether waiting is affordable
 * @param {boolean} [options.isReplacementSaved] - a working certificate is
 *   already saved and only waits to be loaded, so no request is the next step
 * @return {{cause: string|null, code: string|null, safeAction: string,
 *   issuanceStatus: string, prerequisites: string[]}}
 */
export default function deriveRenewalGuidance({
  record = null,
  isRecordUnreadable = false,
  hasNoExternalIp = false,
  isCertificateUsable = true,
  isReplacementSaved = false,
}) {
  const prerequisites = hasNoExternalIp ? ['EXTERNAL_IP'] : [];

  // Nothing can be established, so nothing may be spent on the strength of it.
  if (isRecordUnreadable) {
    return {
      cause: null,
      code: null,
      safeAction: SAFE_ACTION.DO_NOT_OBTAIN,
      issuanceStatus: ISSUANCE_STATUS.UNCERTAIN,
      prerequisites,
    };
  }

  if (record === null) {
    return {
      cause: null,
      code: null,
      safeAction: SAFE_ACTION.OBTAIN,
      issuanceStatus: ISSUANCE_STATUS.NONE,
      prerequisites,
    };
  }

  const { sentence, remedy } = describeRenewalFailure(record.getCode());

  let issuanceStatus = ISSUANCE_STATUS.NONE;

  if (record.isIssuanceSpent()) {
    issuanceStatus = ISSUANCE_STATUS.SPENT;
  } else if (record.isIssuanceUncertain()) {
    issuanceStatus = ISSUANCE_STATUS.UNCERTAIN;
  }

  // An outstanding issuance outranks the cause's own remedy: it is spent, or
  // may be, whether or not this particular failure could be repaired.
  let safeAction = issuanceStatus === ISSUANCE_STATUS.NONE
    ? safeActionForRemedy(remedy, isCertificateUsable)
    : SAFE_ACTION.DO_NOT_OBTAIN;

  // With a working certificate saved and waiting to be loaded, another one is
  // never the next step, whatever the cause would allow on its own: loading
  // that one brings the node back, and once the cause is repaired renewal
  // comes back around by itself.
  if (isReplacementSaved && safeAction !== SAFE_ACTION.DO_NOT_OBTAIN) {
    safeAction = SAFE_ACTION.WAIT_AFTER_LOCAL_FIX;
  }

  return {
    cause: sentence,
    code: record.getCode(),
    safeAction,
    issuanceStatus,
    prerequisites,
  };
}
