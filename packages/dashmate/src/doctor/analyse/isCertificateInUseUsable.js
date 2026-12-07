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
 * would have said. A served sample is only evidence once it is known to come
 * from this node's gateway - something else answering on the port says nothing
 * about it. Anything not shown to be broken counts as working, as it did before
 * the served sample was consulted.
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

  if (served?.state !== 'served' || served.identityVerified === false) {
    return true;
  }

  const servedExpiresAt = new Date(served.certificate?.validTo).getTime();
  const sampledAt = samples.date?.getTime() ?? Date.now();

  return !(servedExpiresAt <= sampledAt);
}
