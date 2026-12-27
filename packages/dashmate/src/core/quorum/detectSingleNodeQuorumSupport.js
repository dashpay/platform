import { execFile } from 'node:child_process';
import { promisify } from 'node:util';

export default async function detectSingleNodeQuorumSupport(pin, run = promisify(execFile)) {
  const dashd = async (flag) => {
    const args = ['run', '--rm', '--pull=never'];
    if (pin.platform) { args.push('--platform', pin.platform); }
    const { stdout } = await run('docker', [...args, pin.pullRef, 'dashd', flag], { timeout: 30000 });
    return stdout;
  };
  const help = await dashd('-help-debug');
  const has = (flag) => new RegExp(`(?:^|\\s)-${flag}(?:=|\\s|$)`).test(help);
  if (!has('llmqtestparams')) { throw new Error(`Unrecognized dashd help from ${pin.imageId}`); }
  const version = await dashd('--version');
  const coreVersion = version.match(/version v?(\d+\.\d+\.\d+[^\s]*)/i)?.[1];
  if (!coreVersion) { throw new Error(`Unrecognized dashd version from ${pin.imageId}`); }
  const rotation = has('llmqtestv17params') && has('dip0024quorumsheight');
  return { coreVersion, profile: rotation ? 'rotation' : 'legacy' };
}

export function applySingleNodeProfile(config, profile) {
  const rotation = profile === 'rotation';
  const size = rotation ? '3:1' : '1:1';
  config.set('core.local.llmq', {
    instantSend: rotation ? 'llmq_test_dip0024' : 'llmq_test_instantsend',
    dip0024QuorumsHeight: rotation ? 2147483646 : null,
    params: {
      test: size,
      testInstantSend: size,
      testV17: rotation ? size : null,
      testDip0024: rotation ? '4:1' : null,
      testPlatform: size,
    },
  });
  config.set('platform.drive.abci.instantLock.quorum', {
    llmqType: rotation ? 103 : 104, dkgInterval: 24, activeSigners: 2, rotation,
  });
}
