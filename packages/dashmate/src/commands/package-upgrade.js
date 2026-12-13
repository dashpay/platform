import { Command, Flags } from '@oclif/core';
import lockfile from 'proper-lockfile';
import path from 'node:path';
import installVerifiedPackage, { exactPrerelease } from '../update/installVerifiedPackage.js';
import { DEB_STATE_DIR, prepareDebStateDirectory } from '../update/autoUpdateSupervisor.js';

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
    const lockPath = path.join(DEB_STATE_DIR, 'auto-update.lock');
    let compromised;
    const release = await lockfile.lock(lockPath, {
      realpath: false,
lockfilePath: lockPath,
stale: 60000,
      retries: { retries: 1860, factor: 1, minTimeout: 10000 },
      onCompromised: (error) => { compromised = error; },
    });
    try {
      const result = await installVerifiedPackage({
        mode: 'manual',
approvedMajor: flags.major,
prerelease: flags.prerelease,
        assertLock: () => { if (compromised) { throw compromised; } },
      });
      this.log(JSON.stringify(result));
    } finally {
      if (!compromised) { await release(); }
    }
  }
}
