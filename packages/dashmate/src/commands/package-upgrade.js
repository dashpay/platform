import { Command, Flags } from '@oclif/core';
import lockfile from 'proper-lockfile';
import path from 'node:path';
import installVerifiedPackage, { exactPrerelease } from '../update/installVerifiedPackage.js';
import { DEB_STATE_DIR, prepareDebStateDirectory } from '../update/autoUpdateSupervisor.js';

export async function withPackageLock(lockPath, action, retries = { forever: true, factor: 1, minTimeout: 10000 }) {
  let compromised;
  const release = await lockfile.lock(lockPath, {
    realpath: false,
    lockfilePath: lockPath,
    stale: 60000,
    retries,
    onCompromised: (error) => { compromised = error; },
  });
  try {
    return await action(() => { if (compromised) { throw compromised; } });
  } finally {
    if (!compromised) { await release(); }
  }
}

export default class PackageUpgradeCommand extends Command {
  static hidden = true;

  static flags = {
    major: Flags.integer({ required: true, min: 0 }),
    prerelease: Flags.string(),
  };

  async run() {
    if (process.getuid?.() !== 0) { throw new Error('The package installer requires root.'); }
    const { flags } = await this.parse(PackageUpgradeCommand);
    if (flags.prerelease !== undefined) { exactPrerelease(flags.prerelease); }
    prepareDebStateDirectory();
    const result = await withPackageLock(path.join(DEB_STATE_DIR, 'auto-update.lock'), (assertLock) => installVerifiedPackage({
      mode: 'manual', approvedMajor: flags.major, prerelease: flags.prerelease, assertLock,
    }));
    this.log(JSON.stringify(result));
  }
}
