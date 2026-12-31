import { parseVersion } from '../util/remoteInput.js';

/**
 * Characters Debian policy allows in a version, so anything else in apt's output is not a
 * version at all and is refused before it is stored or printed.
 */
export const DEB_VERSION_REGEX = /^[0-9][A-Za-z0-9.+~:-]*$/;

/**
 * Translate a Debian version into the application version it packages.
 *
 * apt speaks Debian versions and dashmate speaks semver, and they are different strings under
 * different orderings: `4.1.0~rc.3-1` is the package, `4.1.0-rc.3` is the application. The
 * translation is mechanical and one-way:
 *
 * - an epoch (`1:`) is a packaging device with no application meaning, so it is dropped;
 * - the Debian revision is everything after the last hyphen — it identifies a rebuild of the
 *   same application version, so it is dropped too;
 * - `~` is Debian's prerelease idiom, sorting below the release it precedes, which is exactly
 *   what a semver prerelease tag means, so the two map onto each other.
 *
 * Anything the result cannot be validated as is refused rather than approximated. In
 * particular the legacy scheme oclif emitted, `4.1.0.bfc80249b9-1`, has no application version
 * to recover: truncating it to `4.1.0` would silently equate a release with a random build of
 * it. Callers get an unknown carrying the raw string instead of a wrong number.
 *
 * @param {string} debVersion
 * @return {string|null} application version, or null when the package version does not carry one
 */
export function debVersionToApplicationVersion(debVersion) {
  if (typeof debVersion !== 'string' || !DEB_VERSION_REGEX.test(debVersion)) {
    return null;
  }

  let remainder = debVersion;

  const epochSeparatorIndex = remainder.indexOf(':');

  if (epochSeparatorIndex !== -1) {
    const epoch = remainder.slice(0, epochSeparatorIndex);

    if (!/^\d+$/.test(epoch)) {
      return null;
    }

    remainder = remainder.slice(epochSeparatorIndex + 1);
  }

  const revisionSeparatorIndex = remainder.lastIndexOf('-');
  const upstreamVersion = revisionSeparatorIndex === -1
    ? remainder
    : remainder.slice(0, revisionSeparatorIndex);

  // The release script uses two tildes for dev builds and one for other prereleases.
  return parseVersion(upstreamVersion.replace(/~~?/, '-'));
}

/**
 * The name a Debian package of dashmate is published under as a release asset: the version
 * without its epoch, and with `~` written as `.`, so the name survives the upload.
 *
 * @param {string} debVersion
 * @param {string} arch
 * @return {string}
 */
export function debAssetName(debVersion, arch) {
  return `dashmate_${debVersion.replace(/^\d+:/, '').replace(/~+/g, '.')}_${arch}.deb`;
}
