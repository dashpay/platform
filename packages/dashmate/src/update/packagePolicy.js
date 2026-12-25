import { isStepAllowed } from './autoUpdatePolicy.js';

export function chainObservations(rows) {
  return rows.map((row) => {
    const peers = row.chainId
      ? rows.filter((other) => other.network === row.network && other.chainId === row.chainId) : [row];
    const chainNextEpoch = Math.max(...peers.map((peer) => peer.lockIn?.nextEpoch ?? 0)) || null;
    return { ...row, chainNextEpoch };
  });
}

export function openLockIn(row, installed) {
  return row.lockInApplies && row.lockIn?.latest < row.chainNextEpoch
    && installed.protocolVersion > 0 && installed.protocolVersion < row.chainNextEpoch;
}

export default function createPackagePolicy(rows, installed) {
  const votes = chainObservations(rows);
  const open = (row) => openLockIn(row, installed);
  if (!votes.length || votes.some((row) => row.mode === 'on-lock-in' && !open(row))) { return null; }
  const permitsRow = (row, release, rebuild) => isStepAllowed(row.mode, {
    from: installed.version,
    to: release.version,
    rebuild,
    running: row.lockInApplies ? row.lockIn?.latest : undefined,
    fromProtocol: installed.protocolVersion,
    toProtocol: release.protocolVersion,
    nextEpoch: row.chainNextEpoch,
    unattended: release.unattended,
    ceiling: true,
  });
  const limited = votes.find((row) => row.mode === 'patches' && !open(row));
  const locked = votes.some(open);
  return {
    scope: limited ? 'patch' : 'major',
    scopeBlocker: locked ? limited?.project : undefined,
    locked,
    permits: (release, rebuild) => votes.every((row) => permitsRow(row, release, rebuild)),
    blocker: (release, rebuild) => votes.find((row) => !permitsRow(row, release, rebuild))?.project,
  };
}
