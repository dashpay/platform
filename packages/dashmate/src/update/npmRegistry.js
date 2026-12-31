import path from 'path';

import { UNPRINTABLE } from '../util/sanitizeRemoteText.js';

export const DEFAULT_NPM_REGISTRY = 'https://registry.npmjs.org/';

const CHILD_PATH = '/usr/sbin:/usr/bin:/sbin:/bin';

/**
 * Whether a value is usable as a filesystem path we will execute or read.
 *
 * A normalized absolute path can contain printable Unicode, including in an npm prefix.
 *
 * @param {*} value
 * @return {boolean}
 */
export function isUsableAbsolutePath(value) {
  return typeof value === 'string'
    && value.length > 0
    && path.isAbsolute(value)
    && value === path.normalize(value)
    && value.search(UNPRINTABLE) === -1;
}

/**
 * Normalize a registry for both lookup and installation.
 *
 * @param {*} value
 * @return {string|null}
 */
export function normalizeNpmRegistry(value) {
  if (typeof value !== 'string' || value.search(UNPRINTABLE) !== -1 || !/^https:\/\//i.test(value)) {
    return null;
  }

  const url = URL.parse(value);

  if (url === null || url.username || url.password || /[?#]/.test(url.href)) {
    return null;
  }

  return `${url.origin}${url.pathname.replace(/\/+$/, '')}/`;
}

/**
 * Environment for npm.
 *
 * npm's launcher falls back to whatever `node` PATH resolves when it cannot find one beside
 * itself, so the directory of the node currently running dashmate is prepended - a value we
 * computed, never one we inherited. HOME is passed through because it is where npm's own
 * configuration and the global prefix an operator may have set both live.
 *
 * @param {NodeJS.ProcessEnv} env
 * @param {string} nodeExecPath
 * @return {Object}
 */
export function buildNpmEnv(env, nodeExecPath) {
  const home = isUsableAbsolutePath(env?.HOME) ? env.HOME : null;
  const nodeDir = path.dirname(nodeExecPath);

  return {
    PATH: `${nodeDir}:${CHILD_PATH}`,
    LANG: 'C',
    LC_ALL: 'C',
    ...(home === null ? {} : { HOME: home }),
  };
}

/**
 * Locate the npm executable that owns this installation without consulting PATH.
 *
 * @param {Object} options
 * @param {string} options.npmGlobalPrefix
 * @param {string} options.nodeExecPath
 * @param {function(string): Promise<boolean>} options.pathExists
 * @return {Promise<string|null>}
 */
export async function locateNpmExecutable({ npmGlobalPrefix, nodeExecPath, pathExists }) {
  const candidates = [...new Set([
    path.join(npmGlobalPrefix, 'bin', 'npm'),
    path.join(path.dirname(nodeExecPath), 'npm'),
  ])];

  return candidates.reduce(async (previousPromise, candidate) => {
    const previous = await previousPromise;

    if (previous !== null) {
      return previous;
    }

    return await pathExists(candidate) ? candidate : null;
  }, Promise.resolve(null));
}
