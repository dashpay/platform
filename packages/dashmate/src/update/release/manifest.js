export const METADATA_LIMIT = 16384;

export function ascii(bytes) {
  if (!Buffer.isBuffer(bytes) || bytes.length > METADATA_LIMIT || bytes.some((byte) => byte > 127)) {
    throw new Error('Expected bounded ASCII release metadata');
  }
  return bytes.toString('ascii');
}

export function strictBase64(value) {
  const decoded = Buffer.from(value, 'base64');
  if (!value || decoded.toString('base64') !== value) { throw new Error('Invalid base64'); }
  return decoded;
}

export function parseManifest(bytes) {
  const lines = ascii(bytes).split('\n');
  if (lines.pop() !== '' || !lines.length || lines.length > 64) { throw new Error('Invalid manifest lines'); }
  const files = new Map();
  let previous = '';
  for (const line of lines) {
    const match = /^([0-9a-f]{64}) {2}(dashmate[A-Za-z0-9._-]*)$/.exec(line);
    if (!match || match[2] <= previous) { throw new Error('Invalid or unordered manifest entry'); }
    const [, hash, name] = match;
    files.set(name, hash);
    previous = name;
  }
  return files;
}
