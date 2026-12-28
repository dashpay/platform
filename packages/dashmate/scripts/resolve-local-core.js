import { appendFileSync } from 'node:fs';
import { asValue } from 'awilix';
import createDIContainer from '../src/createDIContainer.js';
import HomeDir from '../src/config/HomeDir.js';

// Resolve the stock image before restoring any pins from the network cache
// or replacing the runner's image lock with commit-specific overrides.
const home = HomeDir.createTemp();
try {
  const container = await createDIContainer({ DASHMATE_HOME_DIR: home.getPath() });
  const configFile = container.resolve('createConfigFile')();
  container.register({ configFile: asValue(configFile) });
  const local = configFile.getConfig('local');
  const compose = container.resolve('dockerCompose');
  const { pins: { core } } = await compose.prepareImages(local, { serviceNames: ['core'] });
  let { digest } = core;
  if (!digest) {
    const image = await container.resolve('docker').getImage(core.pullRef).inspect();
    const refs = image.RepoDigests.filter((ref) => ref.startsWith(`${core.repository}@`));
    if (refs.length !== 1) { throw new Error(`Expected a unique digest for ${core.pullRef}`); }
    [, digest] = refs[0].split('@');
  }
  const profile = process.env.NODE_COUNT === '1' ? (await compose.probeLocalCore(core)).profile : 'multi';
  appendFileSync(
    process.env.GITHUB_OUTPUT,
    `digest=${digest}\nref=${core.repository}@${digest}\nprofile=${profile}\n`,
  );
} finally {
  home.remove();
}
