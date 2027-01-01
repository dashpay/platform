import sanitizeRemoteText from '../util/sanitizeRemoteText.js';
import { formatImagePlatform, getInspectedImagePlatform, parseImagePlatform } from './imagePlatform.js';
import withAbort from '../util/withAbort.js';

export default function inspectDockerImage(docker, image, { platform, signal } = {}) {
  if (!platform && !signal) {
    return docker.getImage(image).inspect();
  }

  // Dockerode's image.inspect does not forward the platform or abort signal.
  return withAbort(signal, () => new Promise((resolve, reject) => {
    docker.modem.dial({
      path: `/images/${encodeURIComponent(image)}/json?`,
      method: 'GET',
      options: platform ? { platform } : {},
      ...(signal ? { abortSignal: signal } : {}),
      statusCodes: { 200: true, 404: 'no such image', 500: 'server error' },
    }, (error, result) => (error ? reject(error) : resolve(result)));
  }));
}

export async function imageUnavailableReason(docker, image, platform, signal) {
  try {
    const metadata = await inspectDockerImage(docker, image, { platform, signal });
    if (!platform) {
      return null;
    }

    // Engines before API 1.49 ignore the inspect selector.
    const actual = getInspectedImagePlatform(metadata);
    const target = formatImagePlatform(platform);
    if (!actual) {
      return `has no verifiable platform metadata for ${target}`;
    }
    const observed = formatImagePlatform(actual);
    return observed === target ? null : `has platform ${sanitizeRemoteText(observed)}, expected ${target}`;
  } catch (e) {
    signal?.throwIfAborted();
    if (e.statusCode === 404) {
      return platform ? `is missing for ${formatImagePlatform(platform)}` : 'is missing on the host';
    }

    throw new Error(`Failed to check image ${image}: ${sanitizeRemoteText(e.message)}`);
  }
}

export function prepareDockerImageFactory(docker, dockerPull) {
  return async function prepareDockerImage(image) {
    let target = process.env.DOCKER_DEFAULT_PLATFORM;
    if (!target) {
      const daemon = await docker.info();
      target = `${daemon.OSType}/${daemon.Architecture}`;
    }
    const platform = parseImagePlatform(target);
    const name = formatImagePlatform(platform);
    if (await imageUnavailableReason(docker, image, platform)) {
      await dockerPull(image, undefined, name);
      const unavailable = await imageUnavailableReason(docker, image, platform);
      if (unavailable) { throw new Error(`Cannot prepare ${image}: it ${unavailable}`); }
    }
    return name;
  };
}
