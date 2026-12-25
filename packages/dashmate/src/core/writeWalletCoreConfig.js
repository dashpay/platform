import fs from 'node:fs';
import path from 'node:path';
import { TEMPLATES_DIR } from '../constants.js';

export default function writeWalletCoreConfig(config, homeDir, renderTemplate) {
  const file = homeDir.joinPath(config.getName(), 'core', 'dash.wallet.conf');
  const options = structuredClone(config.options);
  options.core.masternode.enable = false;
  const wallet = renderTemplate(path.join(TEMPLATES_DIR, 'core/dash.conf.dot'), options);
  // The temporary file holds the same secrets as the node's config, so it gets
  // the same permissions. Core reads both through bind mounts.
  const nodeConfig = homeDir.joinPath(config.getName(), 'core', 'dash.conf');
  const stats = fs.statSync(nodeConfig, { throwIfNoEntry: false });
  // eslint-disable-next-line no-bitwise
  const mode = stats && stats.mode & 0o777;
  // A process exit during wallet startup skips the normal cleanup.
  fs.rmSync(file, { force: true });
  try {
    fs.writeFileSync(file, wallet, { flag: 'wx', mode });
    // The umask narrows the mode given at creation
    if (mode !== undefined) { fs.chmodSync(file, mode); }
  } catch (e) {
    fs.rmSync(file, { force: true });
    throw e;
  }
  return file;
}
