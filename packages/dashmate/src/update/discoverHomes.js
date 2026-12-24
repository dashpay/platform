import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { lookupUser, readTimerHomeOverride } from './autoUpdateSupervisor.js';
import { enabledTimerUsers, POSIX_USERNAME } from './systemdTimers.js';
import { AUTO_UPDATE_DEADLINE_EXCEEDED, preStopBudget } from './autoUpdateDeadline.js';
import { isUsableAbsolutePath } from './npmRegistry.js';
import withAbort from '../util/withAbort.js';
import checkDockerAccess, { SYSTEM_SOCKET } from './checkDockerAccess.js';

export function localAccounts(passwd = fs.readFileSync('/etc/passwd', 'utf8')) {
  const accounts = [{ name: 'root', uid: 0, gid: 0, home: os.userInfo().homedir }];
  for (const line of passwd.split('\n')) {
    const fields = line.split(':');
    const [name, , uid, gid, , home] = fields;
    if (fields.length === 7 && POSIX_USERNAME.test(name) && name !== 'root'
        && /^\d+$/.test(uid) && Number(uid) >= 1000 && Number(uid) !== 65534 && name !== 'nobody'
        && /^\d+$/.test(gid) && Number(uid) < 0xffffffff && Number(gid) < 0xffffffff
        && isUsableAbsolutePath(home)) {
      accounts.push({ name, uid: Number(uid), gid: Number(gid), home });
    }
  }
  return accounts;
}

function systemSocket() {
  return fs.statSync(SYSTEM_SOCKET, { throwIfNoEntry: false })?.isSocket();
}

// Only lstat the directory. Config files and locks belong to the owner's phase.
export default async function discoverHomes({
  signal, requested, registered = enabledTimerUsers(), passwd, execute,
  access = checkDockerAccess, socket = systemSocket, lstat = fs.promises.lstat,
} = {}) {
  const homes = new Map();
  const available = socket();
  const accounts = localAccounts(passwd);
  const candidates = [
    ...(requested ? [{ ...requested, requested: true }] : []),
    ...Array.from(registered, (name) => ({ name, explicit: true })),
    ...accounts.map((account) => ({ name: account.name, account })),
  ];
  let stalled = false;
  for (const candidate of candidates) {
    signal?.throwIfAborted();
    const { name, explicit = false } = candidate;
    const required = explicit || candidate.requested;
    if (!required && (!available || stalled)) { break; }
    try {
      if (!available) { throw new Error('No system Docker socket.'); }
      if (stalled) { throw new Error('Home scan stopped after a mount timeout.'); }
      const account = candidate.account ?? (name === 'root' ? accounts[0] : await lookupUser(name, execute));
      if (!await access(account, { signal })) { throw new Error('No access to system Docker.'); }
      const override = explicit ? await readTimerHomeOverride(name, { signal, execute }) : candidate.override;
      const directory = override ?? path.join(account.home, '.dashmate');
      const budget = preStopBudget(Date.now() + 5000, signal);
      let stats;
      try {
        stats = await withAbort(budget.signal, () => lstat(directory, { bigint: true }));
      } finally {
        budget.dispose();
      }
      if (!stats.isDirectory() || Number(stats.uid) !== account.uid) {
        throw new Error('Expected a real Dashmate directory owned by the account.');
      }
      const id = `${stats.dev}:${stats.ino}`;
      const prior = homes.get(id);
      if (!prior || explicit) {
        homes.set(id, {
          id, name, account, path: directory, explicit, requested: candidate.requested || prior?.requested,
        });
      }
    } catch (error) {
      signal?.throwIfAborted();
      if (error.code === AUTO_UPDATE_DEADLINE_EXCEEDED) { stalled = true; }
      if (required) { homes.set(candidate, { ...candidate, error }); }
    }
  }
  return [...homes.values()];
}
