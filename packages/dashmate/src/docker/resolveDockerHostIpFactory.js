import os from 'os';
import { WritableStream } from 'memory-streams';
import { utilityImage } from '../update/images/direct.js';
import isWSL from '../util/isWSL.js';

/**
 * @param {Docker} docker
 * @param {prepareDockerImage} prepareDockerImage
 * @return {resolveDockerHostIp}
 */
export default function resolveDockerHostIpFactory(docker, prepareDockerImage) {
  /**
   * @typedef {resolveDockerHostIp}
   * @return {Promise<string>}
   */
  async function resolveDockerHostIp() {
    const image = utilityImage('utility');
    const imagePlatform = await prepareDockerImage(image);

    const platform = os.platform();

    const hostConfig = {
      AutoRemove: true,
    };

    if (platform !== 'darwin' && platform !== 'win32' && !isWSL()) {
      hostConfig.ExtraHosts = ['host.docker.internal:host-gateway'];
    }

    const writableStream = new WritableStream();

    const [result] = await docker.run(
      image,
      [],
      writableStream,
      {
        platform: imagePlatform,
        Entrypoint: ['sh', '-c', 'ping -c1 host.docker.internal | sed -nE \'s/^PING[^(]+\\(([^)]+)\\).*/\\1/p\''],
        HostConfig: hostConfig,
      },
      {},
    );

    const output = writableStream.toString();

    if (result.StatusCode !== 0) {
      throw new Error(`Can't get host.docker.internal IP address: ${output}`);
    }

    return output.trim();
  }

  return resolveDockerHostIp;
}
