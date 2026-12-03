export const DEFAULT_NPM_REGISTRY = 'https://registry.npmjs.org/';

/**
 * Normalize a registry for both lookup and installation.
 *
 * @param {*} value
 * @return {string|null}
 */
export function normalizeNpmRegistry(value) {
  if (typeof value !== 'string' || !/^https:\/\//i.test(value)) {
    return null;
  }

  const url = URL.parse(value);

  if (url === null || url.username || url.password || /[?#]/.test(url.href)) {
    return null;
  }

  return `${url.origin}${url.pathname.replace(/\/+$/, '')}/`;
}
