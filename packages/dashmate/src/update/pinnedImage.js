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

// The classic store reports the config ID in Image. The containerd store may report
// the index there and the selected platform's local image ID in ImageManifestDescriptor.
export function runningImageId(container, expected) {
  const id = container?.ImageID ?? container?.Image;
  return id && id === expected ? id : container?.ImageManifestDescriptor?.digest ?? id;
}
