import semver from 'semver';

import { NETWORK_MAINNET, NETWORK_TESTNET } from '../constants.js';

export const AUTO_UPDATE_MODES = Object.freeze(['off', 'on-lock-in', 'patches', 'all']);
export const DEFAULT_AUTO_UPDATE_MODE = 'on-lock-in';
export const UPDATE_SCOPES = Object.freeze(['patch', 'minor', 'major']);

export function resolveAutoUpdateMode(network, stored) {
  return stored ?? ([NETWORK_MAINNET, NETWORK_TESTNET].includes(network) ? DEFAULT_AUTO_UPDATE_MODE : 'off');
}

export function isFinalRelease(version) {
  return semver.valid(version) !== null && semver.prerelease(version) === null;
}

export function isUpdateWithinScope(current, candidate, mode, rebuild = false) {
  const from = semver.parse(current);
  const to = semver.parse(candidate);
  if (!from || !to || to.prerelease.length !== 0 || !(semver.gt(to, from) || (rebuild && semver.eq(to, from)))) {
    return false;
  }

  return mode === 'major' || (to.major === from.major
    && (mode === 'minor' || (mode === 'patch' && to.minor === from.minor)));
}

export function waitHours(from, to) {
  return isUpdateWithinScope(from, to, 'patch', true) ? 6 : 72;
}

export function isStepAllowed(mode, {
  from, to, rebuild = false, running, fromProtocol, toProtocol, nextEpoch, unattended, ceiling = false,
}) {
  if (unattended === false || !isUpdateWithinScope(from, to, 'major', rebuild)) { return false; }
  if (mode === 'all') { return true; }
  const known = [running, fromProtocol, toProtocol, nextEpoch].every((v) => Number.isSafeInteger(v) && v > 0);
  const unlocks = known && running < nextEpoch && fromProtocol < toProtocol
    && (!ceiling || toProtocol <= nextEpoch);
  return (mode === 'on-lock-in' && unlocks)
    || (mode === 'patches' && (unlocks || isUpdateWithinScope(from, to, 'patch', rebuild)));
}
