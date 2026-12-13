import { defaultRunCommand } from './resolveUpdateCandidate.js';
import { SUPERVISOR_ENV } from './autoUpdateSupervisor.js';
import { exactPrerelease } from './installVerifiedPackage.js';

export default async function manualPackageUpgrade(approvedMajor, prerelease, run = defaultRunCommand) {
  if (!Number.isSafeInteger(approvedMajor) || approvedMajor < 0) { throw new Error('Invalid approved major version.'); }
  const args = [
    '-i', `PATH=${SUPERVISOR_ENV.PATH}`, 'LC_ALL=C', 'HOME=/root',
    '/usr/bin/dashmate', 'package-upgrade', '--major', String(approvedMajor),
  ];
  if (prerelease !== undefined) { args.push('--prerelease', exactPrerelease(prerelease)); }
  const root = process.geteuid?.() === 0;
  const output = await run(root ? '/usr/bin/env' : '/usr/bin/sudo', root ? args : ['-n', '--', '/usr/bin/env', ...args], {
    cwd: '/', timeout: 0, env: SUPERVISOR_ENV,
  });
  return JSON.parse(output);
}
