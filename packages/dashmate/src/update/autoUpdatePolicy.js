import semver from 'semver';

export const AUTO_UPDATE_MODES = Object.freeze(['off', 'patch', 'minor', 'major']);

export function isFinalRelease(version) {
  return semver.valid(version) !== null && semver.prerelease(version) === null;
}

export function isUpdateWithinPolicy(current, candidate, mode, rebuild = false) {
  const from = semver.parse(current);
  const to = semver.parse(candidate);
  if (!from || !to || to.prerelease.length !== 0 || !(semver.gt(to, from) || (rebuild && semver.eq(to, from)))) {
    return false;
  }

  return mode === 'major' || (to.major === from.major
    && (mode === 'minor' || (mode === 'patch' && to.minor === from.minor)));
}
