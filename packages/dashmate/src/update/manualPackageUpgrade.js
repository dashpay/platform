import { execFileSync } from 'node:child_process';
import { defaultRunCommand } from './resolveUpdateCandidate.js';
import { SUPERVISOR_ENV } from './packageEnvironment.js';
import { exactPrerelease } from './installVerifiedPackage.js';

export default async function manualPackageUpgrade(approvedMajor, prerelease, {
  interactive = false, run = defaultRunCommand, root = process.geteuid?.() === 0, authenticate = execFileSync,
} = {}) {
  if (!Number.isSafeInteger(approvedMajor) || approvedMajor < 0) { throw new Error('Invalid approved major version.'); }
  const args = [
    '-i', `PATH=${SUPERVISOR_ENV.PATH}`, 'LC_ALL=C', 'HOME=/root',
    '/usr/bin/dashmate', 'package-upgrade', '--major', String(approvedMajor),
  ];
  if (prerelease !== undefined) { args.push('--prerelease', exactPrerelease(prerelease)); }
  const invoke = () => run(root ? '/usr/bin/env' : '/usr/bin/sudo', root ? args : ['-n', '--', '/usr/bin/env', ...args], {
    cwd: '/', timeout: 0, env: SUPERVISOR_ENV,
  }).then(JSON.parse);
  let result;
  try {
    result = await invoke();
  } catch (error) {
    if (root || !interactive || error.code !== 1 || error.stderr?.trim() !== 'sudo: a password is required') { throw error; }
    authenticate('/usr/bin/sudo', ['-v'], { cwd: '/', env: SUPERVISOR_ENV, stdio: 'inherit' });
    result = await invoke();
  }
  // A competing tick replaced the executable while the helper waited for its lock.
  // Start the installed helper after it has released that lock, with the original consent.
  if (result.outcome === 'retry-installed') { result = await invoke(); }
  if (result.outcome === 'retry-installed') { throw new Error('Dashmate changed again while waiting. Retry the upgrade.'); }
  return result;
}
