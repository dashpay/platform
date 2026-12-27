/**
 * Whether the pair on disk is a verified replacement for the certificate the
 * gateway serves.
 *
 * A restart makes the gateway load whatever is on disk, so it may only be
 * advised once the disk copy is known to be better on every count that
 * matters. Outliving what is on the wire is necessary and nowhere near
 * sufficient: the wire sample carries a fingerprint and a date, while whether
 * the pair matches its key, names this address, or is self-signed comes from
 * the checks run over the files in the same collection.
 *
 * Fails closed. An absent verdict is not a passing one - a report collected by
 * an older dashmate carries none at all - and neither is one that merely
 * stopped short of failing. The verdict must also be about the pair the probe
 * measured: the two samples are taken moments apart, and a renewal landing
 * between them means the file that was judged is not the file that would be
 * loaded.
 *
 * @param {Object} served - a sample with state 'served'
 * @param {Object|undefined} installed - the checks over the files on disk
 * @param {number} sampledAt
 * @return {boolean}
 */
export function isOnDiskVerifiedReplacement(served, installed, sampledAt) {
  const servedExpiresAt = new Date(served.certificate?.validTo).getTime();
  const onDiskExpiresAt = served.onDisk
    ? new Date(served.onDisk.validTo).getTime()
    : null;
  const isOnDiskNewer = onDiskExpiresAt !== null && onDiskExpiresAt > servedExpiresAt;

  return isOnDiskNewer
    && onDiskExpiresAt > sampledAt
    && installed?.status === 'CHECKS_PASSED'
    && Boolean(installed.fingerprint256)
    && installed.fingerprint256 === served.onDisk?.fingerprint256;
}

/**
 * Whether a working certificate is saved and only waits to be loaded: this
 * node's gateway serves one that has expired, and the pair on disk is a
 * verified replacement for it.
 *
 * Loading that pair is then the repair, and asking the authority for another
 * certificate is not. Every doctor analyser that derives renewal guidance asks
 * it here, so one problem cannot say to load the saved certificate while
 * another in the same report says to request a new one.
 *
 * @param {Samples} samples
 * @return {boolean}
 */
export default function isReplacementCertificateSaved(samples) {
  const served = samples.getServiceInfo('gateway', 'servedCertificate');

  // Only a certificate known to come from this node's gateway says anything
  // about what that gateway would load.
  if (served?.state !== 'served' || served.identityVerified !== true) {
    return false;
  }

  const installed = samples.getServiceInfo('gateway', 'installedCertificate');
  const sampledAt = samples.date?.getTime() ?? Date.now();
  const servedExpiresAt = new Date(served.certificate?.validTo).getTime();

  return servedExpiresAt <= sampledAt
    && served.matchesOnDisk === false
    && isOnDiskVerifiedReplacement(served, installed, sampledAt);
}
