import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import detectInstallMethod, { INSTALL_METHODS } from './detectInstallMethod.js';
import { isUsableAbsolutePath } from './npmRegistry.js';

export const AUTO_UPDATE_REQUIREMENTS = 'Automatic updates require a Linux .deb installation or a user-writable global npm installation.';

export const POSIX_USERNAME = /^[a-zA-Z_][a-zA-Z0-9_.-]*\$?$/;

export function assertSupportedInstall(install, euid, platform = process.platform) {
  if (platform === 'linux' && install.method === INSTALL_METHODS.DEB) {
    return;
  }
  if (platform === 'linux' && install.method === INSTALL_METHODS.NPM && euid !== 0
    && isUsableAbsolutePath(install.binPath)
    && isUsableAbsolutePath(install.evidence?.npmGlobalPrefix)) {
    try {
      const prefix = install.evidence.npmGlobalPrefix;
      fs.accessSync(path.join(prefix, 'lib', 'node_modules'), fs.constants.W_OK);
      fs.accessSync(path.join(prefix, 'bin'), fs.constants.W_OK);
      return;
    } catch {
      // A global install outside the user's writable prefix needs manual updates.
    }
  }
  throw new Error(AUTO_UPDATE_REQUIREMENTS);
}

function hostId() {
  try {
    return fs.readFileSync('/etc/machine-id', 'utf8').trim() || os.hostname();
  } catch {
    return os.hostname();
  }
}

function cronQuote(value) {
  return `'${value.replaceAll("'", "'\\''").replaceAll('%', "'\\%'")}'`;
}

export function getCronLine({
  home, node, dashmate, machineId = hostId(),
}) {
  if (![home, node, dashmate].every(isUsableAbsolutePath)) {
    throw new Error('Automatic updates require absolute Dashmate, Node and home paths.');
  }
  const digest = createHash('sha256')
    .update(machineId)
    .update('\0')
    .update(home)
    .digest();
  const slot = Number(digest.readBigUInt64BE() % 360n);
  const hour = Math.floor(slot / 60);
  const hours = [hour, hour + 6, hour + 12, hour + 18].join(',');
  return `${slot % 60} ${hours} * * * DASHMATE_HOME_DIR=${cronQuote(home)} `
    + `${cronQuote(node)} ${cronQuote(dashmate)} auto-update >> ${cronQuote(path.join(home, 'dashmate-auto-update.log'))} 2>&1`;
}

export async function getAutoUpdateActivation(homeDir, detect = detectInstallMethod) {
  if (process.platform !== 'linux') {
    throw new Error(AUTO_UPDATE_REQUIREMENTS);
  }
  const install = await detect();
  const { uid, username } = os.userInfo();
  assertSupportedInstall(install, uid);

  if (install.method === INSTALL_METHODS.DEB) {
    if (!POSIX_USERNAME.test(username)) {
      throw new Error('Automatic updates require a POSIX username for the systemd timer.');
    }
    return `sudo systemctl enable --now dashmate-auto-update@${username}.timer`;
  }

  return getCronLine({
    home: path.resolve(homeDir.getPath()),
    node: process.execPath,
    dashmate: install.binPath,
  });
}
