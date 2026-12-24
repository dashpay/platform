import fs from 'node:fs';
import path from 'node:path';
import { TEMPLATES_DIR } from '../constants.js';

export default function writeWalletCoreConfig(config, homeDir, renderTemplate) {
  const file = homeDir.joinPath(config.getName(), 'core', 'dash.wallet.conf');
  const options = structuredClone(config.options);
  options.core.masternode.enable = false;
  const wallet = renderTemplate(path.join(TEMPLATES_DIR, 'core/dash.conf.dot'), options);
  // A process exit during wallet startup skips the normal cleanup.
  fs.rmSync(file, { force: true });
  fs.writeFileSync(file, wallet, { flag: 'wx' });
  return file;
}
