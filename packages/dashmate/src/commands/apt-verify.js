import { Command } from '@oclif/core';
import { runAptVerify } from '../update/release/aptHook.js';

export default class AptVerifyCommand extends Command {
  static hidden = true;

  static description = 'Check the dashmate package apt is about to unpack (run by the apt hook)';

  async run() {
    await this.parse(AptVerifyCommand);
    process.exitCode = await runAptVerify(process.stdin, process.stderr);
  }
}
