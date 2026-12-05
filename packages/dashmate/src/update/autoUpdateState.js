import fs from 'node:fs';

export const AUTO_UPDATE_STATE = '.auto-update.json';
export const INTERRUPTED_RESTART = 'interrupted-restart';
export const RECOVERY_MESSAGE = 'Run dashmate start to recover the interrupted restart.';
const SOAK_MS = 6 * 3600000;

export function readState(file) {
  try {
    const state = JSON.parse(fs.readFileSync(file, 'utf8'));
    if (state === null || typeof state !== 'object' || Array.isArray(state)) {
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

export function checkSoak(file, { source, packageVersion }, {
  now = Date.now(), dryRun = false, nested = false,
} = {}) {
  const state = readState(file);
  const last = nested ? state.seen : state;
  if (last?.source === source && last.packageVersion === packageVersion
    && Number.isSafeInteger(last.firstSeenAt) && last.firstSeenAt <= now) {
    return now - last.firstSeenAt >= SOAK_MS;
  }

  if (!dryRun) {
    const seen = { source, packageVersion, firstSeenAt: now };
    writeState(file, nested ? { ...state, seen } : seen);
  }

  return false;
}

export function recordRestart(file, name) {
  const state = readState(file);
  writeState(file, {
    ...state,
    configs: {
      ...state.configs,
      [name]: { outcome: INTERRUPTED_RESTART, message: RECOVERY_MESSAGE },
    },
  });
}
