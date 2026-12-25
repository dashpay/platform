import fs from 'node:fs';
import os from 'node:os';
import { RELEASE_POLICY, RELEASE_SIGNERS } from './release/policy.js';
import { driveSettings } from './probeLockIn.js';
import detectInstallMethod, { INSTALL_METHODS } from './detectInstallMethod.js';

export const NPM_MIGRATION = 'Install the .deb, run npm uninstall -g dashmate and hash -r, then confirm command -v dashmate prints /usr/bin/dashmate.';
export const AUTO_UPDATE_REQUIREMENTS = `Automatic updates require a Linux .deb installation. ${NPM_MIGRATION}`;

export const POSIX_USERNAME = /^[a-zA-Z_][a-zA-Z0-9_.-]*\$?$/;

export function assertSupportedInstall(install, euid, platform = process.platform) {
  if (platform === 'linux' && install.method === INSTALL_METHODS.DEB) {
    return;
  }
  throw new Error(AUTO_UPDATE_REQUIREMENTS);
}

export async function getAutoUpdateActivation(homeDir, detect = detectInstallMethod) {
  if (process.platform !== 'linux') {
    throw new Error(AUTO_UPDATE_REQUIREMENTS);
  }
  const install = await detect();
  const { uid, username } = os.userInfo();
  assertSupportedInstall(install, uid);

  if (!POSIX_USERNAME.test(username)) {
    throw new Error('Automatic updates require a POSIX username for the systemd timer.');
  }
  return `sudo systemctl enable --now dashmate-auto-update@${username}.timer`;
}

export function enabledTimerUsers() {
  const users = new Set();
  for (const dir of ['/etc/systemd/system', '/run/systemd/system']) {
    const timers = `${dir}/timers.target.wants`;
    let entries;
    try {
      entries = fs.readdirSync(timers, { withFileTypes: true });
    } catch (error) {
      if (error.code !== 'ENOENT') {
        throw error;
      }
      continue;
    }
    for (const entry of entries) {
      const match = /^dashmate-auto-update@(.+)\.timer$/.exec(entry.name);
      if (entry.isSymbolicLink() && match && POSIX_USERNAME.test(match[1])) {
        users.add(match[1]);
      }
    }
  }
  return users;
}

export async function inactiveReason(config, homeDir, { detect, signers = RELEASE_SIGNERS } = {}) {
  const mode = config.get('dashmate.autoUpdate.mode');
  if (mode === 'off' || !mode) { return null; }
  let activation;
  try {
    activation = await getAutoUpdateActivation(homeDir, detect);
  } catch {
    return 'automatic updates need the Debian package';
  }
  if (mode === 'on-lock-in') {
    if (!config.get('platform.enable')) { return 'Platform is disabled on this node'; }
    if (!driveSettings(config).lockInApplies) {
      return 'this node runs its own Drive image, which a new Dashmate does not change. Update that image yourself';
    }
  }
  try {
    if (!enabledTimerUsers().has(os.userInfo().username)) {
      return `no timer is enabled. Enable it with ${activation}`;
    }
  } catch {
    return 'could not check whether the automatic update timer is enabled';
  }
  const required = RELEASE_POLICY.unattendedThreshold;
  if (signers.length < required) {
    return `this Dashmate enrolls ${signers.length} of the ${required} maintainers that unattended updates need`;
  }
  return null;
}
