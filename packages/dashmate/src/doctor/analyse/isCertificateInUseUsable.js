/**
 * Whether the node still has a working certificate, as far as the samples show.
 *
 * Decides whether waiting for the next automatic renewal is affordable, and
 * every doctor analyser that derives renewal guidance asks it here, so two
 * problems in one report cannot reach different decisions about the same
 * certificate.
 *
 * The files on disk failing their checks settle it. So does a certificate the
 * gateway serves that has already expired, which matters most when the sample
 * of the files is missing: the wire shows the node is dark whatever that sample
 * would have said. A served sample is read only once its identity check has
 * passed: one that failed may be something else answering on the port, and one
 * never checked - no public address is set, or the report predates the check -
 * could be either, so neither says anything about this node. Its expiry counts
 * only once it is a date: a missing one is no evidence of anything. Anything not
 * shown to be broken counts as working.
 *
 * @param {Samples} samples
 * @return {boolean}
 */
export default function isCertificateInUseUsable(samples) {
  const installed = samples.getServiceInfo('gateway', 'installedCertificate');

  if (installed?.status === 'INVALID') {
    return false;
  }

  const served = samples.getServiceInfo('gateway', 'servedCertificate');

  if (served?.state !== 'served' || served.identityVerified !== true) {
    return true;
  }

  const validTo = served.certificate?.validTo;

  // Parsed as it is, a null expiry is the first instant of 1970, and a number
  // is milliseconds from it - both long expired.
  if (typeof validTo !== 'string' || validTo.length === 0) {
    return true;
  }

  const servedExpiresAt = new Date(validTo).getTime();

  if (!Number.isFinite(servedExpiresAt)) {
    return true;
  }

  // Judged against when the samples were taken, so a report read later is not
  // judged by the reader's clock - unless that time cannot be read.
  const collectedAt = samples.date?.getTime?.();
  const sampledAt = Number.isFinite(collectedAt) ? collectedAt : Date.now();

  return servedExpiresAt > sampledAt;
}
