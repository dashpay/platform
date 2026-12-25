import { loadImageLock } from './lock.js';
import { resolveServiceImages, splitReference } from './resolve.js';
import { readRecordedImages, readImageState } from './state.js';

export function utilityImage(service) {
  const { ref, digest } = loadImageLock().lock.images[service];
  return `${splitReference(ref).repository}@${digest}`;
}

export async function verificationServerImage(config, homeDir, imagePackage = loadImageLock()) {
  const image = config.get('platform.gateway.docker.image');
  const service = { name: 'gateway', image };
  const file = homeDir.joinPath(config.getName(), 'image-pins.json');
  if (imagePackage.lock.flavor === 'helper') {
    const entry = imagePackage.lock.images.gateway;
    if (image === entry.ref || entry.stock?.includes(image)) {
      return `${splitReference(entry.ref).repository}@${entry.digest}`;
    }
    const pin = readRecordedImages(file).pins.gateway;
    const ref = pin?.digest ? pin.pullRef : pin?.observedRef;
    const observed = ref && splitReference(ref);
    if (pin?.configured !== image || !observed?.digest || observed.repository !== splitReference(image).repository) {
      throw new Error('Gateway renewal requires a host-recorded digest for the configured image');
    }
    return ref;
  }
  const { gateway } = await resolveServiceImages(config, {
    services: [service], imagePackage, state: readImageState(file),
  });
  return gateway.pullRef;
}
