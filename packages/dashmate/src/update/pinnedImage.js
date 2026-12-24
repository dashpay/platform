import { loadImageLock } from './images/lock.js';

export function pinnedImage(reference) {
  const match = /^(?:docker\.io\/)?([^@]+)@(sha256:[0-9a-f]{64})$/.exec(reference);
  if (!match) { return null; }
  const [, named, digest] = match;
  const colon = named.lastIndexOf(':');
  const tagged = colon > named.lastIndexOf('/');
  return { repository: tagged ? named.slice(0, colon) : named, digest, tag: tagged ? named.slice(colon + 1) : null };
}

export function samePinnedImage(left, right) {
  const a = pinnedImage(left);
  const b = pinnedImage(right);
  return Boolean(a && b && a.repository === b.repository && a.digest === b.digest);
}

export function installedHelperRef(pin, installedRef) {
  const entry = loadImageLock().lock.images.dashmate_helper;
  if (entry) { return `${entry.ref}@${entry.digest}`; }
  if (pinnedImage(pin?.displayRef) && pin.displayRef.split('@')[0] === installedRef) { return pin.displayRef; }
  return installedRef;
}

const imageManifestTypes = new Set([
  'application/vnd.oci.image.manifest.v1+json',
  'application/vnd.docker.distribution.manifest.v2+json',
]);

export function platformManifest(metadata) {
  const descriptor = metadata?.Descriptor;
  return imageManifestTypes.has(descriptor?.mediaType) ? descriptor : null;
}

// An index may have the same ID for every architecture on some containerd engines.
export function platformImageId(metadata, pinnedDigest) {
  const id = metadata?.Id;
  const descriptor = metadata?.Descriptor;
  const repositoryDigest = metadata?.RepoDigests?.some((ref) => ref.endsWith(`@${id}`));
  const manifest = platformManifest(metadata);
  if (id && id !== pinnedDigest && !repositoryDigest && (id !== descriptor?.digest || manifest)) {
    return id;
  }
  return manifest?.digest ?? null;
}

export function recordedImageId(pin) {
  if (!pin?.imageId) { return null; }
  return pin.imageId !== pin.digest || pin.imageId === pin.platformManifestDigest ? pin.imageId : null;
}

// The classic store reports the config ID in Image. The containerd store may report
// the index there and the selected platform's local image ID in ImageManifestDescriptor.
export function runningImageId(container, expected) {
  const id = container?.ImageID ?? container?.Image;
  return id && id === expected ? id : container?.ImageManifestDescriptor?.digest ?? id;
}

export function replicaImageState(containers, pin, count) {
  const target = recordedImageId(pin);
  const ids = containers.map((info) => runningImageId(info, target) ?? null);
  return {
    runningImageIds: ids,
    restartNeeded: Boolean(pin && (!target || !Number.isInteger(count)
      || ids.length !== count || ids.some((id) => id !== target))),
  };
}
