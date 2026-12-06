import fs from 'node:fs';
import { DASHMATE_VERSION } from '../constants.js';
import renderConfigFlag from '../util/renderConfigFlag.js';
import { normalizeNpmRegistry } from './npmRegistry.js';

export const AUTO_UPDATE_STATE = '.auto-update.json';
export const INTERRUPTED_RESTART = 'interrupted-restart';
export function getRecoveryMessage(name, { stopped, coreRunning, masternode } = {}) {
  const flag = renderConfigFlag(name);
  let command = `dashmate restart${masternode ? ' --safe' : ''} ${flag}`;
  if (stopped === true) {
    command = `dashmate start ${flag}`;
  } else if (coreRunning === false) {
    command = `dashmate stop ${flag} && dashmate start ${flag}`;
  }
  return `Run ${command} to recover the interrupted restart.`;
}
const SOAK_MS = 6 * 3600000;
const SEEN_RETENTION_MS = 7 * 24 * 3600000;

const OUTCOMES = new Set([
  'off', 'up-to-date', 'update-available', 'upgraded', 'package-skipped', 'soaking',
  'unknown', 'failed', 'deferred', 'applied', INTERRUPTED_RESTART, 'not-running',
  'outside-policy', 'apply-available', 'restarted', 'skipped',
]);

function isRecord(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function isOutcomeRecord(value) {
  return isRecord(value) && OUTCOMES.has(value.outcome);
}

export function readState(file) {
  try {
    const state = JSON.parse(fs.readFileSync(file, 'utf8'));
    if (!isRecord(state)
      || (state.outcome !== undefined && !OUTCOMES.has(state.outcome))
      || (state.package !== undefined && !isOutcomeRecord(state.package))
      || (state.configs !== undefined && (!isRecord(state.configs)
        || !Object.values(state.configs).every(isOutcomeRecord)))) {
      throw new Error(`Invalid automatic update state in ${file}`);
    }
    return state;
  } catch (error) {
    if (error.code !== 'ENOENT') {
      throw error;
    }
    return {};
  }
}

export function writeState(file, state) {
  const temp = `${file}.tmp`;
  // The tick lock excludes other writers. A killed tick can leave a temp file.
  fs.rmSync(temp, { force: true });
  fs.writeFileSync(temp, `${JSON.stringify(state, null, 2)}\n`, { mode: 0o600, flag: 'wx', flush: true });
  fs.renameSync(temp, file);
}

export function checkSoak(file, { source, packageVersion, details }, {
  now = Date.now(), dryRun = false,
} = {}) {
  const registry = source === 'npm-registry' ? normalizeNpmRegistry(details?.registryUrl) : null;
  if (source === 'npm-registry' && registry === null) {
    throw new Error('Could not identify the npm registry for package soak.');
  }

  const state = readState(file);
  const key = JSON.stringify([source, registry, packageVersion]);
  const seen = Object.fromEntries(Object.entries(state.seen ?? {})
    .filter(([, entry]) => Number.isSafeInteger(entry?.firstSeenAt)
      && Number.isSafeInteger(entry.lastSeenAt)
      && entry.firstSeenAt <= entry.lastSeenAt && entry.lastSeenAt <= now
      && now - entry.lastSeenAt < SEEN_RETENTION_MS));
  const firstSeenAt = seen[key]?.firstSeenAt ?? now;
  if (!dryRun) {
    seen[key] = { firstSeenAt, lastSeenAt: now };
    writeState(file, { ...state, seen });
  }

  return now - firstSeenAt >= SOAK_MS;
}

export function recordConfigOutcome(file, name, result) {
  const state = readState(file);
  writeState(file, {
    ...state,
    configs: { ...state.configs, [name]: result },
  });
}

export function recordRestart(file, name, { targetVersion = DASHMATE_VERSION, expectedReplicas } = {}) {
  recordConfigOutcome(file, name, {
    outcome: INTERRUPTED_RESTART,
    targetVersion,
    expectedReplicas,
    startedAt: new Date().toISOString(),
  });
}

export function recordDeferredTick(file, { message, packageResult }) {
  writeState(file, {
    ...readState(file),
    lastTickAt: new Date().toISOString(),
    outcome: 'deferred',
    deferredBeforeConfigChecks: true,
    message,
    ...(packageResult ? {
      newerOutsidePolicy: packageResult.newerOutsidePolicy ?? null,
      package: packageResult,
    } : {}),
  });
}

export function recordPackageFailure(file, mode, packageResult) {
  writeState(file, {
    ...readState(file),
    lastTickAt: new Date().toISOString(),
    mode,
    outcome: 'failed',
    deferredBeforeConfigChecks: false,
    message: undefined,
    installedVersion: null,
    newerOutsidePolicy: packageResult.newerOutsidePolicy ?? null,
    package: { ...packageResult, outcome: 'failed' },
  });
}
