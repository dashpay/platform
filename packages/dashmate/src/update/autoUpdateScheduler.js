import os from 'node:os';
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
