import semver from 'semver';

export const AUTO_UPDATE_MODES = Object.freeze(['off', 'patch', 'minor', 'major']);

export function isUpdateWithinPolicy(current, candidate, mode, rebuild = false) {
  const from = semver.parse(current);
  const to = semver.parse(candidate);
  if (!from || !to || !(semver.gt(to, from) || (rebuild && semver.eq(to, from)))) {
    return false;
  }

  return mode === 'major' || (to.major === from.major
    && (mode === 'minor' || (mode === 'patch' && to.minor === from.minor)));
}
