import https from 'node:https';
import { createHash } from 'node:crypto';
import fs from 'node:fs/promises';
import { once } from 'node:events';
import { pipeline } from 'node:stream/promises';
import { Transform } from 'node:stream';
import semver from 'semver';
import { METADATA_LIMIT } from './manifest.js';

export const GITHUB = 'https://github.com/dashpay/platform';
export const FEED_LIMIT = 2 * 1024 * 1024;
export const PACKAGE_LIMIT = 300000000;
export const APT_POOL = 'https://apt.services.dash.org/dashmate/pool/main/d/dashmate';
const client = new https.Agent({ keepAlive: false });

export function checkedRedirect(from, location) {
  const next = new URL(location, from);
  if (next.protocol !== 'https:' || next.username || next.password || next.port
    || !(next.hostname === 'github.com' || next.hostname.endsWith('.githubusercontent.com'))
    || from.hostname === 'apt.services.dash.org') { throw new Error('Refused release asset redirect'); }
  return next;
}

export function releaseVersions(feed, current, withinPolicy) {
  if (feed.length > FEED_LIMIT) { throw new Error('Release feed exceeds 2 MiB'); }
  const links = feed.toString('utf8').matchAll(/<link\s[^<>]*\/>/g);
  const href = /\shref="https:\/\/github\.com\/dashpay\/platform\/releases\/tag\/v(\d+\.\d+\.\d+)"/;
  const versions = Array.from(links, ([link]) => href.exec(link)?.[1]).filter(Boolean);
  return [...new Set(versions.filter((v) => semver.valid(v) && semver.gt(v, current) && withinPolicy(v)))]
    .sort(semver.rcompare);
}

export async function discoverReleases(fetch, current, withinPolicy, locked, notes) {
  const versions = new Set();
  let url = `${GITHUB}/releases.atom`;
  for (let page = 0; page < (locked ? 5 : 1); page++) {
    try {
      const feed = await fetch(url, { cap: FEED_LIMIT });
      for (const version of releaseVersions(feed, current, withinPolicy)) { versions.add(version); }
      const tags = feed.toString().matchAll(/<link\s[^<>]*href="https:\/\/github\.com\/dashpay\/platform\/releases\/tag\/(v[\w.-]+)"/g);
      const last = Array.from(tags).at(-1)?.[1];
      if (!last) { break; }
      url = `${GITHUB}/releases.atom?after=${last}`;
    } catch (error) {
      if (!page) { throw error; }
      notes.push(`Could not read release page ${page + 1}: ${error.message}`);
      break;
    }
  }
  return [...versions].sort(semver.rcompare);
}

export function clampRetryAt(time, now) {
  return Math.min(now + 86400000, Math.max(now + 300000, Number.isFinite(time) ? time : 0));
}

export function retryAt(header, now = Date.now()) {
  const time = /^\d+$/.test(header) ? now + Number(header) * 1000 : Date.parse(header);
  return clampRetryAt(time, now);
}

// `timeout` bounds the whole transfer, including redirects; the socket stall timeout applies separately.
export async function fetchRelease(url, { cap = METADATA_LIMIT, destination, timeout } = {}) {
  let target = new URL(url);
  if (target.protocol !== 'https:' || target.username || target.password || target.port
    || !['github.com', 'apt.services.dash.org'].includes(target.hostname)) { throw new Error('Invalid release URL'); }
  const signal = AbortSignal.timeout(timeout ?? (destination ? 600000 : 30000));
  try {
    for (let hops = 0; ; hops += 1) {
      const request = https.get(target, { agent: client, signal, timeout: 15000 });
      request.on('timeout', () => request.destroy(Object.assign(new Error('Release source stalled'), { code: 'ETIMEDOUT' })));
      const [response] = await once(request, 'response');
      request.on('error', (error) => response.destroy(error));
      try {
        if ([301, 302, 303, 307, 308].includes(response.statusCode)) {
          if (hops >= 3 || !response.headers.location) { throw new Error('Invalid release redirect chain'); }
          target = checkedRedirect(target, response.headers.location);
          continue;
        }
        if (response.statusCode !== 200) {
          throw Object.assign(new Error(`Release source returned HTTP ${response.statusCode}`), {
            status: response.statusCode,
            nextAttempt: [403, 429].includes(response.statusCode) || response.statusCode >= 500
              ? retryAt(response.headers['retry-after']) : undefined,
          });
        }
        if (Number(response.headers['content-length']) > cap) { throw new Error('Release file exceeds size limit'); }
        let count = 0;
        const hash = createHash('sha256');
        const chunks = [];
        const bounded = new Transform({
          transform(chunk, encoding, done) {
            count += chunk.length;
            if (count > cap) { return done(new Error('Release file exceeds size limit')); }
            hash.update(chunk);
            return done(null, chunk);
          },
        });
        if (destination) {
          const handle = await fs.open(destination, 'wx', 0o600);
          try {
            await pipeline(response, bounded, handle.createWriteStream(), { signal });
          } catch (error) {
            // Close and remove the partial file this call created so a retry can open it again.
            await handle.close().catch(() => {});
            await fs.rm(destination, { force: true });
            throw error;
          }
          return hash.digest('hex');
        }
        await pipeline(response, bounded, async (source) => {
          for await (const chunk of source) { chunks.push(chunk); }
        }, { signal });
        return Buffer.concat(chunks);
      } finally {
        response.destroy();
      }
    }
  } catch (error) {
    if (signal.aborted || error.code === 'ETIMEDOUT') {
      throw Object.assign(new Error('Release source timed out', { cause: error }), { nextAttempt: retryAt() });
    }
    throw error;
  }
}
