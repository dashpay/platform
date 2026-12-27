import fs from 'node:fs';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import semver from 'semver';
import { SCOPED_REPOSITORIES } from './scopes.js';
import { verifiedHeld } from './resolve.js';

export function readRecordedImages(file) {
  let state;
  try {
    state = JSON.parse(fs.readFileSync(file, 'utf8'));
  } catch (error) {
    if (error.code !== 'ENOENT') { throw error; }
    state = { pins: {}, floors: {}, keys: {} };
  }
  return state;
}

export function readImageState(file, scopes = SCOPED_REPOSITORIES) {
  const state = readRecordedImages(file);
  for (const [repo, scope] of scopes) {
    const keys = scope.trusted.map(({ fingerprint }) => fingerprint);
    if (state.keys[repo]?.some((key) => !keys.includes(key))) {
      for (const name of Object.keys(state.floors)) {
        if (name.startsWith(`${repo}:`)) { delete state.floors[name]; }
      }
    }
    state.keys[repo] = keys;
  }
  for (const [service, pin] of Object.entries(state.pins)) {
    if (pin.authority === 'signature') {
      const checked = verifiedHeld(pin, scopes);
      if (!checked || checked.version !== pin.version) { delete state.pins[service]; }
    }
  }
  return state;
}

export function commitImageState(file, state, pins) {
  const { floors } = state;
  const cache = state.cache ?? {};
  Object.assign(state, { cache });
  Object.assign(state.pins, pins);
  for (const pin of Object.values(pins)) {
    if (!['signature', 'seed'].includes(pin.authority)) { continue; }
    if (pin.evidence) { cache[`${pin.repository}@${pin.digest}`] = pin; }
    const key = `${pin.repository}:${semver.prerelease(pin.version)?.[0] ?? 'final'}`;
    if (!floors[key] || semver.gt(pin.version, floors[key])) { floors[key] = pin.version; }
  }
  fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
  const temporary = `${file}.${randomUUID()}.tmp`;
  fs.writeFileSync(temporary, JSON.stringify(state), { mode: 0o600, flag: 'wx' });
  try {
    fs.renameSync(temporary, file);
  } finally {
    fs.rmSync(temporary, { force: true });
  }
}
