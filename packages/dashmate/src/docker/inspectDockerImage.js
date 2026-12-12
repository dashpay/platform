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
