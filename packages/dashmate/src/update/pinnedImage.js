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
