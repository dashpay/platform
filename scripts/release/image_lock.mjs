import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { metadataAt } from './release_metadata.mjs';
import { pathToFileURL } from 'node:url';
import defaultCoreImage from '../../packages/dashmate/configs/defaults/coreImage.js';
import { firstParty, loadImageLock } from '../../packages/dashmate/src/update/images/lock.js';
import { publisherSignatures, registryClient } from '../../packages/dashmate/src/update/images/registry.js';
import { compileScopes, SCOPED_REPOSITORIES } from '../../packages/dashmate/src/update/images/scopes.js';
import { DIGEST, VERSION, hasImageConflict, verifyImage } from '../../packages/dashmate/src/update/images/verify.js';

const core = 'dashpay/dashd';
const gh = (...args) => execFileSync('gh', args, { maxBuffer: 16 * 1024 * 1024 });
function listReleases(repo) {
  const query = '.[] | select(.draft | not) | [.tag_name,.assets_url] | @tsv';
  const result = gh('api', '--paginate', `repos/${repo}/releases?per_page=100`, '--jq', query);
  const rows = result.toString().trimEnd().split('\n');
  return rows.filter(Boolean).map((row) => {
    const [tag, assetsUrl] = row.split('\t');
    return { tag_name: tag, assets_url: assetsUrl };
  });
}
const line = (version) => version.split('.').slice(0, 2).join('.');
const final = (version) => VERSION.test(version) && !version.includes('-');

export function compareVersion(a, b) {
  const components = (v) => {
    const [base, channel = ''] = v.split('-');
    const [label, number = '0'] = channel.split('.');
    return [...base.split('.').map(Number), ['dev', 'alpha', 'beta', 'rc', ''].indexOf(label), Number(number)];
  };
  const right = components(b);
  return components(a).map((value, i) => value - right[i]).find((diff) => diff) || 0;
}

export function predecessor(target, versions) {
  return versions.filter((v) => final(v) && compareVersion(v, target) < 0)
    .sort((a, b) => compareVersion(b, a))[0];
}

export function seedTrack(version, previous, seed, defaultTrack) {
  return previous && line(previous) === line(version) && seed ? line(seed.version) : defaultTrack;
}

export function selectSeed(candidates, track, minimum, previous) {
  if (hasImageConflict(candidates)) { throw new Error('Conflicting signed Core payloads'); }
  const selected = candidates.filter((s) => final(s.version) && s.version.startsWith(`${track}.`)
    && compareVersion(s.version, minimum) >= 0 && (!previous || compareVersion(s.version, previous.version) >= 0))
    .sort((a, b) => compareVersion(b.version, a.version))[0];
  if (!selected) { throw new Error('No versioned Core signature on the required release track'); }
  return selected;
}

export function checkPlatforms(document, exact) {
  const platforms = (document.manifests || []).filter((m) => !(m.platform?.os === 'unknown'
    && m.platform?.architecture === 'unknown' && m.annotations?.['vnd.docker.reference.type'] === 'attestation-manifest'))
    .map((m) => `${m.platform?.os}/${m.platform?.architecture}`);
  if (!['linux/amd64', 'linux/arm64'].every((p) => platforms.includes(p)) || (exact && platforms.length !== 2)) {
    throw new Error('Unexpected image index platforms');
  }
}

export function payloadFor(repository, digest, version) {
  if (!Object.values(firstParty).includes(repository) || !DIGEST.test(digest) || !VERSION.test(version)) {
    throw new Error('Invalid release image identity');
  }
  return Buffer.from(JSON.stringify({
    critical: {
      identity: { 'docker-reference': `index.docker.io/${repository}` },
      image: { 'docker-manifest-digest': digest },
      type: 'cosign container image signature',
    },
    optional: { version },
  }));
}

export async function checkEntries(lock, client = registryClient) {
  for (const [name, entry] of Object.entries(lock.images)) {
    if (name !== 'core') {
      const [repo, tag] = entry.ref.split(':');
      const { manifest } = await client(repo.includes('/') ? repo : `library/${repo}`);
      const { digest, document } = await manifest(tag);
      if (digest !== entry.digest) { throw new Error(`Tag changed: ${entry.ref}`); }
      checkPlatforms(document, Object.hasOwn(firstParty, name));
      process.stdout.write(`dashmate image: ${entry.ref} ${digest}\n`);
    }
  }
}

function asset(release, name, cap) {
  const row = release.assets.find((a) => a.name === name);
  if (!row || row.state !== 'uploaded' || row.size <= 0 || row.size > cap) { throw new Error(`Invalid release asset ${name}`); }
  const bytes = gh('api', '-H', 'Accept: application/octet-stream', new URL(row.url).pathname.slice(1));
  if (row.size !== bytes.length) { throw new Error(`Truncated asset ${name}`); }
  return bytes;
}

export function verifyPredecessorSeed(digest, pair, scopes, previousKey) {
  const { candidates: [seed] } = verifyImage(core, digest, [[pair]], scopes);
  if (seed) { return { ...seed, eligible: true }; }
  // A retired key can establish the previous release's track and floor. Only
  // a signature by a currently enrolled signer may enter the new package.
  const historical = compileScopes([{
    repositories: [core], threshold: 1, signers: [{ id: 'core', keys: [{ pem: previousKey() }] }],
  }]);
  const { candidates: [predecessorSeed] } = verifyImage(core, digest, [[pair]], historical);
  if (!predecessorSeed) { throw new Error('Invalid predecessor seed'); }
  return { version: predecessorSeed.version, eligible: false };
}

function previousSeed(release) {
  if (!release || !release.assets.some((a) => a.name === 'image-lock.json')) { return null; }
  const digest = asset(release, 'image-core.digest', 72).toString().trim();
  const payload = asset(release, 'image-core.payload', 8192);
  const signature = asset(release, 'image-core.cosig', 1024).toString().trimEnd();
  const previousKey = () => execFileSync('git', ['show', `${release.tag_name}:packages/dashmate/image-keys/dashd.pub`]);
  return verifyPredecessorSeed(digest, { payload, signature }, SCOPED_REPOSITORIES, previousKey);
}

function protocol(tag) {
  const file = 'packages/rs-platform-version/src/version/mod.rs';
  const source = execFileSync('git', ['show', `v${tag}:${file}`], { encoding: 'utf8' });
  const match = /^pub const LATEST_VERSION: ProtocolVersion = PROTOCOL_VERSION_(\d+);$/m.exec(source);
  if (!match) { throw new Error('Cannot establish Platform protocol version'); }
  return match[1];
}

async function optionalSource(promise) {
  try { return await promise; } catch (error) { if (error.status === 404) { return []; } throw error; }
}

function releaseHistory(version) {
  const releases = listReleases(process.env.GITHUB_REPOSITORY);
  const previous = predecessor(version, releases.map((r) => r.tag_name.slice(1)));
  const priorRelease = releases.find((r) => r.tag_name === `v${previous}`);
  // Query the paginated asset endpoint, since releases with many SDKs may have more than one page.
  if (priorRelease) {
    priorRelease.assets = JSON.parse(gh('api', '--paginate', '--slurp', new URL(priorRelease.assets_url).pathname.slice(1))).flat();
  }
  return { previous, prior: previousSeed(priorRelease) };
}

async function discoverSeedCandidates(track, minimum, prior, manifest, signatures) {
  const versions = listReleases('dashpay/dash').map((r) => r.tag_name.slice(1))
    .filter((v) => final(v) && v.startsWith(`${track}.`) && compareVersion(v, minimum) >= 0
      && (!prior || compareVersion(v, prior.version) >= 0)).sort((a, b) => compareVersion(b, a));
  const candidates = prior?.eligible ? [prior] : [];
  for (const candidate of versions) {
    const index = await manifest(candidate).catch((error) => {
      if (error.status === 404) { return null; }
      throw error;
    });
    if (index) {
      const sources = await Promise.all([
        optionalSource(signatures(index.digest)), optionalSource(publisherSignatures(core, index.digest, candidate)),
      ]);
      const { candidates: signed } = verifyImage(core, index.digest, sources);
      if (signed.some((s) => s.version !== candidate)) { throw new Error('Core signature and exact tag disagree'); }
      candidates.push(...signed);
      if (signed.length) { break; }
    }
  }
  return candidates;
}

export async function resolveReleaseSeed(version, lock, recorded, {
  history = releaseHistory, protocolFor = protocol, registry = registryClient,
} = {}) {
  const { previous, prior } = history(version);
  const isPatch = previous && line(previous) === line(version);
  if (isPatch && protocolFor(previous) !== protocolFor(version)) { throw new Error('Platform patch changes protocol version'); }
  const track = seedTrack(version, previous, prior, defaultCoreImage.split(':')[1]);
  const { minimum, override } = lock.images.core;
  if (override && (compareVersion(override.version, minimum) < 0
    || (isPatch && prior && line(override.version) !== line(prior.version)))) { throw new Error('Invalid release override'); }
  const { manifest, signatures } = await registry(core);
  const candidates = recorded ? [recorded] : await discoverSeedCandidates(track, minimum, prior, manifest, signatures);
  const seed = selectSeed(candidates, track, minimum, prior);
  if (prior?.eligible && prior.version === seed.version && prior.digest !== seed.digest) {
    throw new Error('Core seed conflicts with the signed predecessor');
  }
  const index = await manifest(seed.version);
  checkPlatforms(index.document, true);
  if (index.digest !== seed.digest) { throw new Error('Core exact tag changed'); }
  return seed;
}

export function expandSeed(directory) {
  const digest = fs.readFileSync(path.join(directory, 'image-core.digest'), 'utf8').trim();
  if (!DIGEST.test(digest)) { throw new Error('Invalid Core seed digest'); }
  const folder = path.join(directory, 'image-signatures/dashpay/dashd');
  fs.mkdirSync(folder, { recursive: true });
  for (const ext of ['payload', 'cosig']) {
    fs.copyFileSync(path.join(directory, `image-core.${ext}`), path.join(folder, `${digest.slice(7)}.${ext}`));
  }
  return loadImageLock(pathToFileURL(path.resolve(directory) + path.sep));
}

export async function generate(version, directory, digests, services = {
  metadataAt, resolveReleaseSeed, expandSeed, checkEntries,
}) {
  if (!VERSION.test(version) || digests.length !== 3 || !digests.every((d) => DIGEST.test(d))) { throw new Error('Invalid image tuple'); }
  const target = (name) => path.join(directory, name);
  fs.mkdirSync(directory, { recursive: true });
  const { lock } = loadImageLock();
  lock.flavor = 'deb';
  const metadata = services.metadataAt(`v${version}`, version);
  const { protocolVersion, unattended } = JSON.parse(metadata);
  lock.protocolVersion = protocolVersion;
  lock.unattended = unattended;
  Object.entries(firstParty).forEach(([service, repo], i) => {
    lock.images[service] = { ref: `${repo}:${version}`, digest: digests[i] };
  });
  const lockBytes = Buffer.from(`${JSON.stringify(lock, null, 2)}\n`);
  if (fs.existsSync(target('image-lock.json'))) {
    if (!fs.readFileSync(target('image-lock.json')).equals(lockBytes)) { throw new Error('Release lock changed on re-entry'); }
    await services.resolveReleaseSeed(version, lock, services.expandSeed(directory).seed);
  } else {
    const seed = await services.resolveReleaseSeed(version, lock);
    fs.writeFileSync(target('image-core.digest'), `${seed.digest}\n`);
    fs.writeFileSync(target('image-core.payload'), Buffer.from(seed.evidence[0].payload, 'base64'));
    fs.writeFileSync(target('image-core.cosig'), seed.evidence[0].signature);
    fs.writeFileSync(target('image-lock.json'), lockBytes);
    services.expandSeed(directory);
  }
  fs.writeFileSync(target('dashmate-release.json'), metadata);
  await services.checkEntries(lock);
  for (const [name, repo] of Object.entries(firstParty)) {
    const file = target(`image-${repo.split('/')[1]}.payload`);
    const bytes = payloadFor(repo, lock.images[name].digest, version);
    if (fs.existsSync(file) && !fs.readFileSync(file).equals(bytes)) { throw new Error('Existing payload changed'); }
    fs.writeFileSync(file, bytes);
  }
}

if (import.meta.main) {
  const [action, ...args] = process.argv.slice(2);
  if (action === 'generate') { await generate(args[0], args[1], args.slice(2)); }
  else if (action === 'index') { checkPlatforms(JSON.parse(fs.readFileSync(args[0])), true); }
  else if (action === 'check') { await checkEntries(expandSeed(args[0]).lock); }
  else { throw new Error('Expected generate, index or check'); }
}
