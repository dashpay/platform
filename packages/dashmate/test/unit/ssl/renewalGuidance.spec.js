import { expect } from 'chai';
import deriveRenewalGuidance, { ISSUANCE_STATUS, SAFE_ACTION } from '../../../src/ssl/renewalGuidance.js';
import RenewalRecord from '../../../src/ssl/renewalRecord/RenewalRecord.js';
import { RENEWAL_FAILURE_CODES } from '../../../src/ssl/renewal-failure.js';

/**
 * @param {string} code
 * @param {Object} [overrides]
 * @return {RenewalRecord}
 */
function failed(code, overrides = {}) {
  return RenewalRecord.fromObject({
    provider: 'letsencrypt',
    outcome: 'failed',
    code,
    attemptedAt: new Date().toISOString(),
    consecutiveFailures: 1,
    ...overrides,
  });
}

describe('deriveRenewalGuidance', () => {
  it('should offer the check whether or not the certificate still works', () => {
    // A repair has been described and the operator needs to know whether it
    // took. There is nothing they can probe: port 80 has no listener outside a
    // renewal. A failed check costs one of five hourly validations, which is
    // not the allowance worth guarding - the weekly one is, and only an
    // outstanding issuance or a spent provider quota can waste that.
    const record = failed(RENEWAL_FAILURE_CODES.PORT_80_UNREACHABLE);

    expect(deriveRenewalGuidance({ record, isCertificateUsable: true }).safeAction)
      .to.equal(SAFE_ACTION.OBTAIN_AFTER_LOCAL_FIX);
    expect(deriveRenewalGuidance({ record, isCertificateUsable: false }).safeAction)
      .to.equal(SAFE_ACTION.OBTAIN_AFTER_LOCAL_FIX);
  });

  // Stated over the whole set rather than case by case. A per-case list is what
  // let a rate limit quietly choose "wait" and an unfamiliar problem type
  // quietly choose "support", each of which stops an operator repairing a port
  // they could have opened.
  it('should give every cause read from a message the same action', () => {
    const messageDerived = [
      RENEWAL_FAILURE_CODES.PORT_80_UNREACHABLE,
      RENEWAL_FAILURE_CODES.PORT_80_WRONG_RESPONDER,
      RENEWAL_FAILURE_CODES.RATE_LIMITED,
      RENEWAL_FAILURE_CODES.CERTIFICATE_CHECK_REFUSED,
    ];

    [true, false].forEach((isCertificateUsable) => {
      const actions = messageDerived.map((code) => deriveRenewalGuidance({
        record: failed(code),
        isCertificateUsable,
      }).safeAction);

      expect(actions).to.deep.equal(
        Array(messageDerived.length).fill(SAFE_ACTION.OBTAIN_AFTER_LOCAL_FIX),
      );
    });
  });

  it('should let an outstanding issuance outrank a cause that could otherwise be repaired', () => {
    const record = failed(RENEWAL_FAILURE_CODES.PORT_80_UNREACHABLE, {
      issuanceSpentAt: new Date().toISOString(),
    });

    const guidance = deriveRenewalGuidance({ record, isCertificateUsable: false });

    expect(guidance.safeAction).to.equal(SAFE_ACTION.DO_NOT_OBTAIN);
    expect(guidance.issuanceStatus).to.equal(ISSUANCE_STATUS.SPENT);
  });

  it('should keep an unread result apart from a confirmed spend', () => {
    const record = failed(RENEWAL_FAILURE_CODES.RESULT_UNKNOWN, {
      issuanceUncertainAt: new Date().toISOString(),
    });

    expect(deriveRenewalGuidance({ record }).issuanceStatus)
      .to.equal(ISSUANCE_STATUS.UNCERTAIN);
  });

  it('should refuse to spend anything on evidence it could not read', () => {
    const guidance = deriveRenewalGuidance({ isRecordUnreadable: true });

    expect(guidance.safeAction).to.equal(SAFE_ACTION.DO_NOT_OBTAIN);
    expect(guidance.issuanceStatus).to.equal(ISSUANCE_STATUS.UNCERTAIN);
  });

  // An outdated helper refused before it asked for anything, so nothing is
  // outstanding and asking is safe. While the certificate works there is no
  // reason to: the helper renews by itself once the node runs the newer
  // dashmate. Once it has stopped working, the certificate has to come first -
  // as a plain request, because the helper's hourly retries refuse the same
  // way and leaving it to them never repairs anything.
  it('should allow a request for an outdated helper only once the certificate has stopped working', () => {
    const record = failed(RENEWAL_FAILURE_CODES.HELPER_OUTDATED);

    expect(deriveRenewalGuidance({ record, isCertificateUsable: false }).safeAction)
      .to.equal(SAFE_ACTION.OBTAIN);
    expect(deriveRenewalGuidance({ record, isCertificateUsable: true }).safeAction)
      .to.equal(SAFE_ACTION.DO_NOT_OBTAIN);
  });

  it('should keep withholding for an outdated helper when an earlier issuance is outstanding', () => {
    [
      { issuanceUncertainAt: new Date().toISOString() },
      { issuanceSpentAt: new Date().toISOString() },
    ].forEach((marker) => {
      const record = failed(RENEWAL_FAILURE_CODES.HELPER_OUTDATED, marker);

      expect(deriveRenewalGuidance({ record, isCertificateUsable: false }).safeAction)
        .to.equal(SAFE_ACTION.DO_NOT_OBTAIN);
    });
  });

  // A working certificate is already saved and only waits to be loaded, so
  // asking the authority for another is never the next step - whatever the
  // cause would allow on its own. The cause still needs repairing, and the
  // renewal after it comes back around by itself.
  it('should allow no request while a working replacement waits to be loaded', () => {
    [
      RENEWAL_FAILURE_CODES.PORT_80_IN_USE,
      RENEWAL_FAILURE_CODES.PROVIDER_UNREACHABLE,
      RENEWAL_FAILURE_CODES.QUOTA_EXHAUSTED,
      RENEWAL_FAILURE_CODES.CERTIFICATE_FILE_MISSING,
    ].forEach((code) => {
      expect(deriveRenewalGuidance({
        record: failed(code),
        isCertificateUsable: true,
        isReplacementSaved: true,
      }).safeAction, code).to.equal(SAFE_ACTION.WAIT_AFTER_LOCAL_FIX);
    });
  });

  it('should keep withholding while a working replacement waits to be loaded', () => {
    [
      failed(RENEWAL_FAILURE_CODES.HELPER_OUTDATED),
      failed(RENEWAL_FAILURE_CODES.UNKNOWN),
      failed(RENEWAL_FAILURE_CODES.PORT_80_IN_USE, { issuanceUncertainAt: new Date().toISOString() }),
    ].forEach((record) => {
      expect(deriveRenewalGuidance({
        record,
        isCertificateUsable: true,
        isReplacementSaved: true,
      }).safeAction, record.getCode()).to.equal(SAFE_ACTION.DO_NOT_OBTAIN);
    });
  });

  it('should carry the address prerequisite whatever the cause says', () => {
    expect(deriveRenewalGuidance({ hasNoExternalIp: true }).prerequisites)
      .to.contain('EXTERNAL_IP');
  });
});
