import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import Docker from 'dockerode';
import resolveDockerSocketPath from '../docker/resolveDockerSocketPath.js';
import { enabledTimerUsers, hostTimerEnabled, POSIX_USERNAME } from './systemdTimers.js';
import { localAccounts } from './discoverHomes.js';
import { readTimerHomeOverride } from './autoUpdateSupervisor.js';
import { SYSTEM_SOCKET } from './checkDockerAccess.js';
import { RELEASE_POLICY, RELEASE_SIGNERS } from './release/policy.js';
import { driveSettings } from './probeLockIn.js';
import detectInstallMethod, { INSTALL_METHODS } from './detectInstallMethod.js';

export const NPM_MIGRATION = 'Install the .deb, run npm uninstall -g dashmate and hash -r, then confirm command -v dashmate prints /usr/bin/dashmate.';
export const AUTO_UPDATE_REQUIREMENTS = `Automatic updates require a Linux .deb installation. ${NPM_MIGRATION}`;

export { enabledTimerUsers, hostTimerEnabled, POSIX_USERNAME };

export function assertSupportedInstall(install, euid, platform = process.platform) {
  if (platform === 'linux' && install.method === INSTALL_METHODS.DEB) {
    return;
  }
  throw new Error(AUTO_UPDATE_REQUIREMENTS);
}

const ENABLE_TIMER = 'sudo systemctl enable --now dashmate-auto-update.timer';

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
  return hostTimerEnabled() ? null : ENABLE_TIMER;
}

async function coversHome(homeDir) {
  // Status runs as the owner. Compare both sockets using the caller's actual credentials.
  const { uid, username, homedir } = os.userInfo();
  const directory = homeDir.getPath();
  const stat = fs.lstatSync(directory);
  if (!stat.isDirectory() || stat.uid !== uid) { return false; }
  const local = localAccounts().some((account) => account.name === username && account.uid === uid
    && directory === path.join(account.home, '.dashmate'));
  const signal = AbortSignal.timeout(5000);
  if (!local) {
    if (!enabledTimerUsers().has(username)) { return false; }
    const override = await readTimerHomeOverride(username, { signal });
    if (directory !== (override ?? path.join(homedir, '.dashmate'))) { return false; }
  }
  const socket = await resolveDockerSocketPath({ signal });
  const info = (socketPath) => new Docker({ socketPath, timeout: 5000 }).info();
  const system = await info(SYSTEM_SOCKET);
  return Boolean(system.ID) && (socket === SYSTEM_SOCKET || (await info(socket)).ID === system.ID);
}

export async function inactiveReason(config, homeDir, { detect, covers = coversHome, signers = RELEASE_SIGNERS } = {}) {
  const mode = config.get('dashmate.autoUpdate.mode');
  if (mode === 'off' || !mode) { return null; }

  try {
    assertSupportedInstall(await (detect ?? detectInstallMethod)());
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
    if (!hostTimerEnabled()) {
      return `dashmate-auto-update.timer is disabled. Enable it with ${ENABLE_TIMER}`;
    }
  } catch {
    return 'could not check whether the automatic update timer is enabled';
  }
  const uncovered = 'the host timer does not cover this home. See "Custom homes" in the update guide';
  try {
    if (!await covers(homeDir)) { return uncovered; }
  } catch {
    return uncovered;
  }
  const required = RELEASE_POLICY.unattendedThreshold;
  if (signers.length < required) {
    return `this Dashmate enrolls ${signers.length} of the ${required} maintainers that unattended updates need`;
  }
  return null;
}
