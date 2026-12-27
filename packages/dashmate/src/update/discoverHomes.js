import childProcess from 'node:child_process';
import { once } from 'node:events';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { lookupUser, readTimerHomeOverride, SUPERVISOR_ENV } from './autoUpdateSupervisor.js';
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

// A blocked lstat in Node's filesystem pool would keep the supervisor alive
// even after the scan timed out. GNU stat leaves the final symlink unresolved.
async function statHome(directory, { signal }) {
  const child = childProcess.spawn('/usr/bin/stat', ['--format=%f %u %d %i', '--', directory], {
    cwd: '/', env: SUPERVISOR_ENV, stdio: ['ignore', 'pipe', 'pipe'],
  });
  let output = '';
  let diagnostic = '';
  // A failed spawn can emit error without creating either pipe.
  child.stdout?.setEncoding('utf8').on('data', (chunk) => { output += chunk; });
  child.stderr?.setEncoding('utf8').on('data', (chunk) => { diagnostic += chunk; });
  try {
    const [code] = await once(child, 'close', { signal });
    const match = /^([a-f0-9]+) (\d+) (\d+) (\d+)$/.exec(output.trim());
    if (code !== 0 || !match) {
      const reason = diagnostic.trim().split(': ').at(-1);
      const error = new Error(reason || 'Could not stat the Dashmate directory.');
      if (reason === 'No such file or directory') { error.code = 'ENOENT'; }
      throw error;
    }
    const [, mode, uid, dev, ino] = match;
    // Keep device and inode as decimal strings to preserve all 64 bits.
    // eslint-disable-next-line no-bitwise
    const isDirectory = () => (parseInt(mode, 16) & fs.constants.S_IFMT) === fs.constants.S_IFDIR;
    return { uid, dev, ino, isDirectory };
  } finally {
    if (signal.aborted) {
      // A child in uninterruptible sleep may not exit even after SIGKILL.
      child.kill('SIGKILL');
      child.stdout.destroy();
      child.stderr.destroy();
      child.unref();
    }
  }
}

// Only lstat the directory. Config files and locks belong to the owner's phase.
export default async function discoverHomes({
  signal, requested, authorize = false, registered = enabledTimerUsers(), passwd, execute,
  access = checkDockerAccess, socket = systemSocket, lstat = statHome,
} = {}) {
  const homes = new Map();
  const available = socket();
  const accounts = localAccounts(passwd);
  const candidates = [
    ...(requested ? [{ ...requested, requested: true }] : []),
    ...Array.from(registered, (name) => ({ name, explicit: true })),
    ...accounts.map((account) => ({ name: account.name, account })),
  ];
  for (const candidate of candidates) {
    signal?.throwIfAborted();
    const { name, explicit = false } = candidate;
    const required = explicit || candidate.requested;
    if (!required && !available) { break; }
    let directory;
    try {
      if (!available) { throw new Error('No system Docker socket.'); }
      const account = candidate.account ?? (name === 'root' ? accounts[0] : await lookupUser(name, execute));
      if (!await access(account, { signal })) { throw new Error('No access to system Docker.'); }
      const override = explicit ? await readTimerHomeOverride(name, { signal, execute }) : candidate.override;
      directory = override ?? path.join(account.home, '.dashmate');
      const budget = preStopBudget(Date.now() + 5000, signal);
      let stats;
      try {
        stats = await withAbort(budget.signal, () => lstat(directory, { signal: budget.signal }));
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
      const timeout = error.code === AUTO_UPDATE_DEADLINE_EXCEEDED;
      const silent = Boolean(directory && (timeout || error.syscall?.startsWith('spawn')));
      if (required || silent) {
        const reason = timeout ? new Error('no answer within 5 s, its disk or network mount may be hung') : error;
        homes.set(candidate, { ...candidate, path: directory, silent, error: reason });
        if (authorize && silent) { break; }
      } else if (directory && error.code !== 'ENOENT') {
        process.stderr.write(`Could not check Dashmate home for ${name} (${directory}): ${error.message}\n`);
      }
    }
  }
  return [...homes.values()];
}
