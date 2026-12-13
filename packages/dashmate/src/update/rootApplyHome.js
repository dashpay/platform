import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const RESERVED_HOME_ENTRIES = new Set([
  'config.json',
  '.config.json.lock',
  '.update-restart.lock',
  '.auto-update.json',
  '.auto-update.lock',
  '.auto-update.json.tmp',
  '.env',
  'service-configs',
]);

const RESERVED_CONFIG_FILES = new Set([
  'image-pins.json',
  'dynamic-compose.yml',
  'service.env',
  'core/dash.conf',
  'core/insight/dashcore-node.json',
  'core/tor/torrc',
  'platform/drive/abci/logger.env',
  'platform/drive/tenderdash/config.toml',
  'platform/drive/tenderdash/genesis.json',
  'platform/drive/tenderdash/node_key.json',
  'platform/gateway/_zerossl_validation.yaml',
  'platform/gateway/envoy.yaml',
  'platform/gateway/rate_limiter/rate_limiter.yaml',
  'platform/gateway/rate_limiter/statsd_exporter.yaml',
]);

const RESERVED_CONFIG_PREFIXES = [
  'platform/gateway/ssl/',
  'platform/gateway/lego/',
];

function configuredLogPaths(configs, home) {
  const paths = [];
  const add = (entry, base = process.cwd()) => {
    if (typeof entry === 'string' && entry.trim() !== '') {
      paths.push(path.resolve(base, entry));
    }
  };
  for (const cfg of configs) {
    if (!cfg || typeof cfg !== 'object') {
      continue;
    }
    add(cfg.core?.log?.filePath);
    if (cfg.platform?.enable) {
      const abciLogs = cfg.platform.drive?.abci?.logs;
      if (abciLogs && typeof abciLogs === 'object') {
        for (const logger of Object.values(abciLogs)) {
          if (logger?.destination !== 'stdout' && logger?.destination !== 'stderr') {
            add(logger?.destination);
          }
        }
      }
      const gatewayLogs = cfg.platform.gateway?.log?.accessLogs;
      if (Array.isArray(gatewayLogs)) {
        for (const log of gatewayLogs) {
          if (log?.type === 'file') {
            add(log?.path);
          }
        }
      }
      add(cfg.platform.drive?.tenderdash?.log?.path);
      add(cfg.platform.dapi?.rsDapi?.logs?.accessLogPath, home);
    }
  }

  return paths;
}

function assertTrustedLogPath(file, uid) {
  const parent = path.dirname(file);
  const { root } = path.parse(parent);
  let current = root;
  let writableParent = false;
  for (const component of ['', ...parent.slice(root.length).split(path.sep).filter(Boolean)]) {
    current = path.join(current, component);
    const stat = fs.lstatSync(current, { throwIfNoEntry: false });
    if (!stat && !writableParent) {
      return;
    }
    // A sticky directory protects existing entries owned by root or the operator.
    /* eslint-disable no-bitwise */
    if (!stat?.isDirectory() || (stat.uid !== 0 && stat.uid !== uid)
      || ((stat.mode & 0o022) && !(stat.mode & 0o1000))) {
      throw new Error(`Dashmate log path has an untrusted directory at ${current}.`);
    }
    writableParent = Boolean(stat.mode & 0o022);
    /* eslint-enable no-bitwise */
  }
  const stat = fs.lstatSync(file, { throwIfNoEntry: false });
  if ((!stat && writableParent)
    || (stat && (!stat.isFile() || (stat.uid !== 0 && stat.uid !== uid) || stat.nlink !== 1))) {
    throw new Error(`Dashmate log path requires a trusted regular file at ${file}.`);
  }
}

export function assertTrustedConfiguredLogs(home, options) {
  const uid = process.geteuid?.() ?? process.getuid?.();
  configuredLogPaths([options], home).forEach((file) => assertTrustedLogPath(file, uid));
}

/**
 * Collect configured service log file paths inside the Dashmate home so root
 * apply can permit mode 0666 log outputs created by node startup without
 * loosening checks on configuration, locks, or rendered service templates.
 *
 * @param {string} home
 * @return {Set<string>}
 */
function collectAllowedWritableLogPaths(home) {
  const allowed = new Set();
  const configFilePath = path.join(home, 'config.json');
  const configStats = fs.lstatSync(configFilePath, { throwIfNoEntry: false });
  // eslint-disable-next-line no-bitwise
  if (!configStats?.isFile?.() || configStats.uid !== 0 || (configStats.mode & 0o022)) {
    return allowed;
  }

  let parsed;
  try {
    parsed = JSON.parse(fs.readFileSync(configFilePath, 'utf8'));
  } catch {
    return allowed;
  }

  const configs = parsed?.configs;
  if (!configs || typeof configs !== 'object') {
    return allowed;
  }

  const configNames = new Set(Object.keys(configs));
  const addCandidate = (rawPath) => {
    if (typeof rawPath !== 'string' || rawPath.trim() === '') {
      return;
    }
    const resolved = path.isAbsolute(rawPath)
      ? path.resolve(rawPath)
      : path.resolve(home, rawPath);
    const relative = path.relative(home, resolved);
    if (!relative || relative.startsWith('..') || path.isAbsolute(relative)) {
      return;
    }
    const segments = relative.split(path.sep);
    const [topLevel, ...rest] = segments;
    if (RESERVED_HOME_ENTRIES.has(topLevel)) {
      return;
    }
    if (configNames.has(topLevel)) {
      const configRelative = rest.join('/');
      if (!configRelative
        || RESERVED_CONFIG_FILES.has(configRelative)
        || RESERVED_CONFIG_PREFIXES.some((prefix) => configRelative.startsWith(prefix))) {
        return;
      }
    }
    allowed.add(resolved);
  };

  for (const configuredPath of configuredLogPaths(Object.values(configs), home)) {
    assertTrustedLogPath(configuredPath);
    addCandidate(configuredPath);
  }

  return allowed;
}

function assertTrustedHomeContents(directory, allowedWritableLogPaths) {
  for (const name of fs.readdirSync(directory)) {
    const entry = path.join(directory, name);
    const stats = fs.lstatSync(entry, { throwIfNoEntry: false });
    if (!stats) {
      // A concurrent Dashmate process can remove its lock or a temporary file.
      continue;
    }
    if (!stats.isDirectory() && !stats.isFile()) {
      throw new Error(`Dashmate home requires a regular file or directory at ${entry}.`);
    }
    if (stats.uid !== 0) {
      throw new Error(`Dashmate home entry ${entry} belongs to uid ${stats.uid}. Run dashmate as that user.`);
    }
    // eslint-disable-next-line no-bitwise
    if ((stats.mode & 0o022) && !(stats.isFile() && allowedWritableLogPaths.has(entry))) {
      throw new Error(`Dashmate home entry ${entry} allows writes by other users.`);
    }
    if (stats.isDirectory()) {
      assertTrustedHomeContents(entry, allowedWritableLogPaths);
    }
  }
}

/**
 * Resolve the Dashmate home for root without following symlinks.
 *
 * @return {{ home: string, exists: boolean }}
 */
export default function rootApplyHome({ create = true, override = process.env.DASHMATE_HOME_DIR } = {}) {
  if (process.platform !== 'linux') {
    throw new Error('Running dashmate update --apply as root is supported only on Linux. Run dashmate as the node user.');
  }

  const home = path.resolve(override ?? path.join(os.homedir(), '.dashmate'));
  const { root } = path.parse(home);
  const ancestors = home.slice(root.length).split(path.sep).filter(Boolean);
  let current = root;

  for (const component of ['', ...ancestors]) {
    current = path.join(current, component);
    const directory = fs.lstatSync(current, { throwIfNoEntry: false });
    if (!directory && !create) {
      return { home, exists: false };
    }
    if (!directory && current === home) {
      // A sticky parent can accept new entries from other users. Create the
      // leaf ourselves so it cannot be substituted before initialization.
      fs.mkdirSync(home, { mode: 0o700 });
      return { home, exists: true };
    }
    if (!directory?.isDirectory()) {
      throw new Error(`Dashmate home requires a real directory at ${current}.`);
    }
    if (directory.uid !== 0) {
      throw new Error(`Dashmate home path ${current} belongs to uid ${directory.uid}. Run dashmate as that user.`);
    }
    // Other users may create entries in sticky ancestors, but only root may
    // replace an existing root-owned entry. The home itself holds config files.
    // eslint-disable-next-line no-bitwise
    if ((directory.mode & 0o022) && (current === home || !(directory.mode & 0o1000))) {
      throw new Error(`Dashmate home path ${current} allows writes by other users.`);
    }
  }

  // Initialization may migrate every config, so check the existing service
  // files and legacy data as well as the top-level config and lock directories.
  assertTrustedHomeContents(home, collectAllowedWritableLogPaths(home));

  return { home, exists: true };
}
