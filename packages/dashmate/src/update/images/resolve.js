import semver from 'semver';
import lodash from 'lodash';
import { DASHMATE_VERSION } from '../../constants.js';
import { SCOPED_REPOSITORIES } from './scopes.js';
import { DIGEST, VERSION, hasImageConflict, verifyImage } from './verify.js';
import { firstParty, loadImageLock } from './lock.js';
import { registryClient, publisherSignatures } from './registry.js';
import { servicePaths, serviceKey } from './services.js';
import { fetchRelease, FEED_LIMIT } from '../release/fetchRelease.js';

export function splitReference(ref) {
  const normalized = ref.replace(/^(?:docker\.io|index\.docker\.io|registry-1\.docker\.io)\//, '');
  const [name, digest, extra] = normalized.split('@');
  if (extra !== undefined || (digest !== undefined && !DIGEST.test(digest))) { throw new Error('Invalid image digest'); }
  const colon = name.lastIndexOf(':');
  const hasTag = colon > name.lastIndexOf('/');
  return { repository: hasTag ? name.slice(0, colon) : name, tag: hasTag ? name.slice(colon + 1) : undefined, digest };
}

const line = /^(0|[1-9]\d{0,8})(?:\.(0|[1-9]\d{0,8}))?(?:-(rc|beta|alpha|dev))?$/;
function matches(tag, version) {
  if (!tag) { return true; }
  if (VERSION.test(tag)) { return tag === version; }
  const parts = line.exec(tag);
  return parts && Number(parts[1]) === semver.major(version)
    && (!parts[2] || Number(parts[2]) === semver.minor(version))
    && parts[3] === semver.prerelease(version)?.[0];
}

export function isLockDefault(service, stored, image, entry) {
  if (!entry?.digest) { return false; }
  return ['rs_dapi', 'drive_abci'].includes(service) ? stored === null
    : (image === entry.ref || entry.stock?.includes(image));
}

export function appliesOverride(track, override) {
  return override && (!track.digest || track.digest === override.digest) && matches(track.tag, override.version);
}

async function discoverNetwork(repository, track, scopes) {
  let client;
  const registry = () => {
    client ??= registryClient(repository);
    return client;
  };
  const feedRepo = scopes.get(repository).publisher;
  const refs = new Set([track.digest ?? track.tag ?? 'latest']);
  if (!track.digest && !VERSION.test(track.tag)) {
    try {
      const feed = await fetchRelease(`https://github.com/${feedRepo}/releases.atom`, { cap: FEED_LIMIT });
      const links = [...feed.toString().matchAll(/<link\s[^<>]*\bhref="([^"]+)"/g)];
      const prefix = `https://github.com/${feedRepo}/releases/tag/v`;
      const versions = links.map(([, href]) => (href.startsWith(prefix) ? href.slice(prefix.length) : ''))
        .filter((v) => VERSION.test(v) && matches(track.tag, v));
      [...new Set(versions)].sort(semver.rcompare).slice(0, 5).forEach((v) => refs.add(v));
    } catch { /* A feed is an optional hint; the configured tag is always checked. */ }
  }
  const candidates = [];
  let available = true;
  let refused = false;
  let configuredDigest;
  for (const ref of refs) {
    try {
      const digest = DIGEST.test(ref) ? ref : (await (await registry()).manifest(ref)).digest;
      if (ref === (track.digest ?? track.tag ?? 'latest')) { configuredDigest = digest; }
      const responses = await Promise.allSettled([
        registry().then((source) => source.signatures(digest)),
        ...(repository === 'dashpay/dashd' || VERSION.test(ref) || VERSION.test(track.tag)
          ? [publisherSignatures(repository, digest, VERSION.test(ref) ? ref : track.tag, scopes)] : []),
      ]);
      const sources = [];
      for (const response of responses) {
        if (response.status === 'fulfilled') { sources.push(response.value); } else if (response.reason?.status !== 404) { available = false; }
      }
      const result = verifyImage(repository, digest, sources, scopes);
      if (result.errors.length) { refused = true; }
      candidates.push(...result.candidates);
    } catch { available = false; }
  }
  return { candidates, available, refused, configuredDigest };
}

function pin(configured, ref, candidate, authority) {
  const { repository, digest } = splitReference(ref);
  return Object.freeze({
    configured,
    repository,
    authority,
    displayRef: candidate ? `${ref.split('@')[0]}@${candidate.digest}` : ref,
    pullRef: candidate || digest ? `${repository}@${candidate?.digest ?? digest}` : ref,
    digest: candidate?.digest ?? digest ?? null,
    version: candidate?.version ?? null,
    ...(authority === 'signature' ? {
      signers: Object.freeze([...candidate.signers]),
      evidence: Object.freeze(candidate.evidence.map((pair) => Object.freeze({ ...pair }))),
    } : {}),
  });
}

export function verifiedHeld(held, scopes) {
  if (!held?.evidence || !scopes.has(held.repository)) { return null; }
  const pairs = held.evidence.map(({ payload, signature }) => ({ payload: Buffer.from(payload, 'base64'), signature }));
  return verifyImage(held.repository, held.digest, [pairs], scopes).candidates[0] ?? null;
}

export async function resolveServiceImages(config, {
  discover = 'start', services, state = {}, imagePackage = loadImageLock(),
  scopes = SCOPED_REPOSITORIES, network = discoverNetwork,
}) {
  const { lock, seed } = imagePackage;
  const pins = {};
  for (const service of services) {
    const key = serviceKey(service.name, config);
    const path = servicePaths[key];
    const options = path ? config.getStoredOptions() : {};
    const stored = path ? lodash.get(options, `${path}.docker.image`) : undefined;
    const configured = service.image;
    const entry = lock.images[key];
    const allowed = (path ? lodash.get(config.getOptions(), `${path}.docker.allowUnverified`) : undefined)
      ?? ['local', 'devnet'].includes(config.get('network'));
    const derived = ['drive_abci', 'rs_dapi'].includes(key);
    if (service.isBuiltLocally) {
      pins[service.name] = pin(configured, service.localBuildImage, null, 'build');
      continue;
    }
    if (isLockDefault(key, stored, configured, entry)) {
      pins[service.name] = pin(configured, entry.ref, { ...entry, version: splitReference(entry.ref).tag }, 'lock');
      continue;
    }
    const ref = lock.flavor === 'npm' && derived && stored === null ? `${firstParty[key]}:${DASHMATE_VERSION}` : configured;
    const track = splitReference(ref);
    if (!track.digest) { track.tag ??= 'latest'; }
    const { repository } = track;
    const core = repository === 'dashpay/dashd' ? lock.images.core : null;
    const override = core?.override;
    if (appliesOverride(track, override)) {
      if (semver.lt(override.version, core.minimum)) { throw new Error('Core override below minimum'); }
      pins[service.name] = pin(configured, `${repository}:${override.version}`, override, 'override');
      continue;
    }
    if (core && track.tag) {
      const prefix = /^v?(\d+)(?:\.(\d+))?(?:\.(\d+))?/.exec(track.tag);
      const minimum = semver.parse(core.minimum);
      const difference = prefix?.slice(1).filter((part) => part !== undefined)
        .map((part, i) => Number(part) - [minimum.major, minimum.minor, minimum.patch][i])
        .find((part) => part !== 0);
      if (difference < 0 || (VERSION.test(track.tag) && semver.lt(track.tag, minimum))) {
        throw new Error(`${ref} is below the Core minimum ${core.minimum}`);
      }
    }
    if (!scopes.has(repository)) {
      if (!allowed) { throw new Error(`Set allowUnverified for the custom image ${ref}`); }
      pins[service.name] = pin(configured, ref, null, 'unverified');
      continue;
    }
    const eligible = (candidate) => candidate?.repository === repository
      && (!track.digest || track.digest === candidate.digest) && matches(track.tag, candidate.version)
      && (!core || semver.gte(candidate.version, core.minimum));
    const held = verifiedHeld(state.pins?.[service.name], scopes);
    const candidates = [];
    if (eligible(held)) { candidates.push({ ...held, authority: 'signature' }); }
    const floorKey = (version) => `${repository}:${semver.prerelease(version)?.[0] ?? 'final'}`;
    const aboveFloor = (candidate) => track.digest || VERSION.test(track.tag)
      || !state.floors?.[floorKey(candidate.version)]
      || semver.gte(candidate.version, state.floors[floorKey(candidate.version)]);
    if (core && eligible(seed) && (discover !== 'start' || !eligible(held) || !aboveFloor(held)
      || held.version === seed.version)) {
      candidates.push({ ...seed, authority: 'seed' });
    }
    let available = false;
    let notice;
    if (lock.flavor !== 'helper' && (discover === 'update' || (discover === 'start' && !candidates.some(aboveFloor)))) {
      const result = await network(repository, track, scopes).catch(() => ({ candidates: [], available: false }));
      available = result.available;
      const cached = discover === 'update' ? Object.values(state.cache ?? {})
        .filter((cachedPin) => cachedPin.repository === repository)
        .map((cachedPin) => verifiedHeld(cachedPin, scopes)).filter(Boolean) : [];
      const conflicting = hasImageConflict([...result.candidates, ...cached, ...(held ? [held] : [])]);
      if ((result.refused && !result.candidates.length) || conflicting) {
        if (!candidates.some(aboveFloor)) { throw new Error(`Refused signatures for ${ref}`); }
        notice = 'Refused conflicting or invalid image signatures; keeping the verified target';
      } else {
        for (const candidate of [...result.candidates, ...cached.filter(eligible).filter(aboveFloor)]) {
          if (!eligible(candidate) || !aboveFloor(candidate)) {
            if (!result.configuredDigest || candidate.digest === result.configuredDigest) {
              if (eligible(held) && aboveFloor(held) && !track.digest && !VERSION.test(track.tag)) {
                notice = 'Refused the floating tag outside its track, minimum or floor; keeping the verified pin';
                candidates.splice(0, candidates.length, { ...held, authority: 'signature' });
                break;
              }
              throw new Error(`Signed image ${ref} fails its track, minimum or floor`);
            }
            continue;
          }
          candidates.push({ ...candidate, authority: 'signature' });
        }
      }
      if (!notice && result.configuredDigest && !result.candidates.some((c) => c.digest === result.configuredDigest)) {
        notice = 'Docker Hub is ahead of the newest signed release';
      }
    }
    const best = candidates.filter(aboveFloor).sort((a, b) => semver.rcompare(a.version, b.version)
      || Number(b.authority === 'seed') - Number(a.authority === 'seed'))[0];
    if (best) {
      const selected = pin(configured, `${repository}:${best.version}`, best, best.authority);
      const aboveSeed = core && seed && best.authority === 'signature' && semver.gt(best.version, seed.version);
      pins[service.name] = Object.freeze({
        ...selected,
        note: notice ?? (aboveSeed ? 'Core signature above the packaged seed' : null),
        allowUnverifiedUnneeded: Boolean(path && lodash.get(options, `${path}.docker.allowUnverified`)),
      });
    } else if (allowed && !eligible(held) && (available || (discover === 'prepared'
      && state.pins?.[service.name]?.authority === 'unverified'
      && state.pins[service.name].configured === configured && state.pins[service.name].displayRef === ref))) {
      pins[service.name] = pin(configured, ref, null, 'unverified');
    } else {
      throw new Error(`No verified image for ${ref}; the node cannot prepare this service`);
    }
  }
  return Object.freeze(pins);
}
