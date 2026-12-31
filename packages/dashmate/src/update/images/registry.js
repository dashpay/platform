import { createHash } from 'node:crypto';
import { DIGEST, MAX_PAIRS, PAYLOAD_LIMIT, VERSION } from './verify.js';
import { SCOPED_REPOSITORIES } from './scopes.js';

const registry = 'https://registry-1.docker.io';
const manifests = [
  'application/vnd.docker.distribution.manifest.list.v2+json',
  'application/vnd.oci.image.index.v1+json',
  'application/vnd.docker.distribution.manifest.v2+json',
  'application/vnd.oci.image.manifest.v1+json',
].join(', ');
const manifestLimit = 65536;
// Docker Hub serves some blobs from its own Cloudflare R2 bucket. Match the whole
// name: anyone can register a bucket under r2.cloudflarestorage.com.
const hubStorageHost = 'docker-images-prod.6aa30f8b08e16409b46e0173d6de2f56.r2.cloudflarestorage.com';
const cosignType = 'application/vnd.dev.cosign.simplesigning.v1+json';

export function sha256(bytes) {
  return `sha256:${createHash('sha256').update(bytes).digest('hex')}`;
}

async function read(url, cap, { headers = {}, blob = false, request = fetch } = {}) {
  const signal = AbortSignal.timeout(30000);
  const options = { redirect: 'manual', signal, headers };
  let response = await request(url, options);
  if (blob && response.status === 307) {
    await response.body?.cancel();
    const target = new URL(response.headers.get('location') || '', url);
    if (target.protocol !== 'https:' || !(target.hostname.endsWith('.docker.com') || target.hostname === hubStorageHost)
      || target.port || target.username || target.password) {
      // Name only the host: the rest of a blob URL carries signed credentials.
      throw new Error(`Invalid registry blob redirect to ${target.host}`);
    }
    response = await request(target, { redirect: 'manual', signal });
  }
  if (response.status !== 200 || Number(response.headers.get('content-length')) > cap) {
    await response.body?.cancel();
    throw Object.assign(new Error(`Image source refused (HTTP ${response.status} or size limit)`), { status: response.status });
  }
  let size = 0;
  const chunks = [];
  for await (const chunk of response.body) {
    size += chunk.length;
    if (size > cap) { throw new Error('Image source exceeds size limit'); }
    chunks.push(chunk);
  }
  return Buffer.concat(chunks);
}

export async function registryClient(repository, request = fetch) {
  if (!/^[a-z0-9][a-z0-9._-]*\/[a-z0-9][a-z0-9._-]*$/.test(repository)) { throw new Error('Invalid registry repository'); }
  const tokenUrl = new URL('https://auth.docker.io/token');
  tokenUrl.searchParams.set('service', 'registry.docker.io');
  tokenUrl.searchParams.set('scope', `repository:${repository}:pull`);
  const { token } = JSON.parse(await read(tokenUrl, manifestLimit, { request }));
  if (typeof token !== 'string' || !token.length) { throw new Error('Invalid registry token'); }
  const headers = { Authorization: `Bearer ${token}`, Accept: manifests };
  const base = `${registry}/v2/${repository}`;
  async function manifest(reference) {
    if (!DIGEST.test(reference) && !/^[\w][\w.-]{0,127}$/.test(reference)) { throw new Error('Invalid manifest reference'); }
    const bytes = await read(`${base}/manifests/${reference}`, manifestLimit, { headers, request });
    const digest = sha256(bytes);
    if (DIGEST.test(reference) && reference !== digest) { throw new Error('Manifest digest mismatch'); }
    return { document: JSON.parse(bytes), digest };
  }
  async function signatures(digest) {
    if (!DIGEST.test(digest)) { throw new Error('Invalid image digest'); }
    const { document } = await manifest(`sha256-${digest.slice(7)}.sig`);
    if (!Array.isArray(document.layers) || document.layers.length > MAX_PAIRS) { throw new Error('Invalid signature layer count'); }
    const blobs = new Map();
    const pairs = [];
    for (const layer of document.layers) {
      if (layer.mediaType !== cosignType || !DIGEST.test(layer.digest)
        || !Number.isInteger(layer.size) || layer.size < 0 || layer.size > PAYLOAD_LIMIT) {
        throw new Error('Invalid signature layer');
      }
      if (!blobs.has(layer.digest)) {
        const bytes = await read(`${base}/blobs/${layer.digest}`, PAYLOAD_LIMIT, { blob: true, headers, request });
        if (sha256(bytes) !== layer.digest) { throw new Error('Signature layer digest mismatch'); }
        blobs.set(layer.digest, bytes);
      }
      const payload = blobs.get(layer.digest);
      if (payload.length !== layer.size) { throw new Error('Signature layer size mismatch'); }
      pairs.push({ payload, signature: layer.annotations?.['dev.cosignproject.cosign/signature'] });
    }
    return pairs;
  }
  return { manifest, signatures };
}

export async function publisherSignatures(repository, digest, version, scopes = SCOPED_REPOSITORIES) {
  if (!DIGEST.test(digest) || !scopes.has(repository)) { throw new Error('Invalid signature source'); }
  if (repository === 'dashpay/dashd') {
    const base = `https://raw.githubusercontent.com/dashpay/docker.sigs/master/dashd/${digest.slice(7)}`;
    const payload = await read(`${base}.payload`, PAYLOAD_LIMIT);
    const signature = await read(`${base}.cosig`, 1024);
    return [{ payload, signature: signature.toString('utf8').replace(/\n$/, '') }];
  }
  if (!VERSION.test(version)) { throw new Error('Invalid release version'); }
  const { fetchRelease } = await import('../release/fetchRelease.js');
  const asset = `https://github.com/dashpay/platform/releases/download/v${version}/image-${repository.split('/')[1]}`;
  const payload = await fetchRelease(`${asset}.payload`, { cap: PAYLOAD_LIMIT });
  const pairs = [];
  for (const id of new Set(scopes.get(repository).trusted.map((key) => key.id))) {
    try {
      const signature = await fetchRelease(`${asset}.${id}.cosig`, { cap: 1024 });
      pairs.push({ payload, signature: signature.toString('utf8').replace(/\n$/, '') });
    } catch (error) {
      if (error.status !== 404) { throw error; }
    }
  }
  return pairs;
}
