// Release candidates use the consensus rules of their target release.
function before241(version) {
  const [major, minor] = version.split('.').map(Number);
  return major < 24 || (major === 24 && minor < 1);
}

export default function assertLocalCoreCompatible(chain, image, { reset = false } = {}) {
  const change = `Core ${chain.imageId} (${chain.coreVersion}) to ${image.imageId} (${image.coreVersion})`;
  if (chain.profile === 'rotation' && image.profile !== 'rotation') {
    throw new Error(`${change}: rotation is unavailable. Restore the previous image or run dashmate group reset --group local --hard (deletes chain and configs) and set up again.`);
  }
  if (!reset && chain.coreVersion && before241(chain.coreVersion) !== before241(image.coreVersion)) {
    throw new Error(`${change}: incompatible chain across Core 24.1. Restore the previous image or run dashmate group reset --group local (deletes chain data).`);
  }
}
