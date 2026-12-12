import isReplacementCertificateSaved from '../../../../src/doctor/analyse/isReplacementCertificateSaved.js';
import Samples from '../../../../src/doctor/Samples.js';

const HOUR_MS = 60 * 60 * 1000;

describe('isReplacementCertificateSaved', () => {
  let samples;

  /**
   * @param {Object} [overrides]
   */
  function served(overrides = {}) {
    samples.setServiceInfo('gateway', 'servedCertificate', {
      state: 'served',
      identityVerified: true,
      certificate: { fingerprint256: 'AA:BB', validTo: new Date(Date.now() - HOUR_MS).toUTCString() },
      matchesOnDisk: false,
      onDisk: { fingerprint256: 'CC:DD', validTo: new Date(Date.now() + 36 * HOUR_MS).toUTCString() },
      ...overrides,
    });
  }

  beforeEach(() => {
    samples = new Samples();
    samples.setServiceInfo('gateway', 'installedCertificate', {
      status: 'CHECKS_PASSED',
      fingerprint256: 'CC:DD',
    });
  });

  it('should find a checked newer pair waiting behind an expired served certificate', () => {
    served();

    expect(isReplacementCertificateSaved(samples)).to.equal(true);
  });

  // Each of these leaves loading the files on disk unproven as the repair.
  [
    ['the served certificate still works', {
      certificate: { fingerprint256: 'AA:BB', validTo: new Date(Date.now() + HOUR_MS).toUTCString() },
    }],
    ['the gateway already serves the pair on disk', { matchesOnDisk: true }],
    ['the pair on disk has expired too', {
      onDisk: { fingerprint256: 'CC:DD', validTo: new Date(Date.now() - 2 * HOUR_MS).toUTCString() },
    }],
    ['the checks were about another pair', { onDisk: { fingerprint256: 'EE:FF', validTo: new Date(Date.now() + 36 * HOUR_MS).toUTCString() } }],
    ['nothing on disk was sampled', { onDisk: undefined }],
    ['the served certificate may not be this node\'s', { identityVerified: null }],
    ['the served certificate is not this node\'s', { identityVerified: false }],
  ].forEach(([name, overrides]) => {
    it(`should not find one when ${name}`, () => {
      served(overrides);

      expect(isReplacementCertificateSaved(samples)).to.equal(false);
    });
  });

  it('should not find one when the files did not pass their checks', () => {
    samples.setServiceInfo('gateway', 'installedCertificate', { status: 'WARN', fingerprint256: 'CC:DD' });
    served();

    expect(isReplacementCertificateSaved(samples)).to.equal(false);
  });

  it('should not find one with nothing served', () => {
    expect(isReplacementCertificateSaved(samples)).to.equal(false);
  });
});
