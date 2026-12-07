import isCertificateInUseUsable from '../../../../src/doctor/analyse/isCertificateInUseUsable.js';
import Samples from '../../../../src/doctor/Samples.js';

const DAY_MS = 24 * 60 * 60 * 1000;

describe('isCertificateInUseUsable', () => {
  let samples;

  /**
   * @param {Object} [overrides]
   */
  function served(overrides = {}) {
    samples.setServiceInfo('gateway', 'servedCertificate', {
      state: 'served',
      identityVerified: true,
      certificate: { fingerprint256: 'AA:BB', validTo: new Date(Date.now() + 30 * DAY_MS).toUTCString() },
      ...overrides,
    });
  }

  beforeEach(() => {
    samples = new Samples();
  });

  it('should count a node with nothing sampled as working', () => {
    expect(isCertificateInUseUsable(samples)).to.equal(true);
  });

  it('should count files that fail their checks as broken', () => {
    samples.setServiceInfo('gateway', 'installedCertificate', { status: 'INVALID' });

    expect(isCertificateInUseUsable(samples)).to.equal(false);
  });

  it('should count a served certificate that has expired as broken', () => {
    served({
      certificate: { fingerprint256: 'AA:BB', validTo: new Date(Date.now() - DAY_MS).toUTCString() },
    });

    expect(isCertificateInUseUsable(samples)).to.equal(false);
  });

  // Only a certificate known to come from this node's gateway says anything
  // about it: something else may be answering on the port, and with no public
  // address set - or in a report from before the check existed - nothing
  // established which it was.
  [
    ['did not come from this node', false],
    ['was not checked against this node\'s address', null],
    ['predates the identity check', undefined],
  ].forEach(([name, identityVerified]) => {
    it(`should not judge by a certificate that ${name}`, () => {
      served({
        identityVerified,
        certificate: { fingerprint256: 'AA:BB', validTo: new Date(Date.now() - DAY_MS).toUTCString() },
      });

      expect(isCertificateInUseUsable(samples)).to.equal(true);
    });
  });

  // A missing date is no evidence of expiry. Parsed as it is, null becomes the
  // first instant of 1970 - long expired - and a working node would be told to
  // obtain a certificate it does not need.
  [null, undefined, '', 'not a date', 42].forEach((validTo) => {
    it(`should not count a served certificate with no usable expiry (${JSON.stringify(validTo)}) as broken`, () => {
      served({ certificate: { fingerprint256: 'AA:BB', validTo } });

      expect(isCertificateInUseUsable(samples)).to.equal(true);
    });
  });

  // A report whose collection time cannot be read is judged against now.
  it('should judge against now when the samples carry no usable date', () => {
    served({
      certificate: { fingerprint256: 'AA:BB', validTo: new Date(Date.now() - DAY_MS).toUTCString() },
    });
    samples.date = new Date('not a date');

    expect(isCertificateInUseUsable(samples)).to.equal(false);
  });
});
