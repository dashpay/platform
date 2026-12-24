import { parseArgs } from 'node:util';
import { pathToFileURL } from 'node:url';
import {
  connect, getNetwork, loadDotEnv, loadOwnerAuth, loadSchema, readConfig, requireCurrentSchema,
} from './sdk.mjs';

export function fail(exitCode, error, details = {}) {
  throw Object.assign(new Error(error), { exitCode, body: { error, ...details } });
}

export function check(condition, message) {
  if (!condition) fail(2, message);
}

export function options(args, strings, flags = []) {
  const spec = {};
  for (const name of [...strings, 'network']) spec[name] = { type: 'string' };
  for (const name of [...flags, 'json']) spec[name] = { type: 'boolean' };
  try {
    const { values } = parseArgs({ args, options: spec });
    for (const [name, value] of Object.entries(values)) {
      if (typeof value === 'string') {
        values[name] = value.trim();
        check(values[name], `--${name} requires a value.`);
      }
    }
    return values;
  } catch (e) { fail(2, e.message); }
}

export function checkLengths(type, values) {
  const { properties } = loadSchema()[type];
  for (const [name, value] of Object.entries(values)) {
    const limit = properties[name]?.maxLength;
    if (limit && typeof value === 'string') {
      check([...value].length <= limit, `${name} is limited to ${limit} characters.`);
    }
  }
}

export async function context(injected, values, attempt) {
  const network = (values.network ?? injected?.network ?? getNetwork()).toLowerCase();
  if (!attempt) check(['testnet', 'mainnet', 'local'].includes(network), 'Unsupported contract network.');
  const cfg = injected?.cfg ?? readConfig(network);
  const log = injected?.log ?? console.error;
  if (attempt) {
    if (attempt.network !== network || attempt.contractId !== cfg?.contractId) {
      log('Attempt and current network or contract id differ. Using the attempt.');
    }
  } else {
    if (!cfg?.contractId) fail(1, 'Missing contract-id file.');
    requireCurrentSchema(cfg, network);
  }
  const ctx = injected ?? await connect(attempt?.network ?? network);
  return {
    ...ctx, log, cfg: attempt ?? cfg, network: attempt?.network ?? network,
    auth: ctx.auth ?? (async () => {
      try { return await loadOwnerAuth(ctx.sdk, ctx.mod, ctx.network); } catch {
        fail(1, 'Could not load signing identity. Check credentials and SDK protocol support.');
      }
    }),
  };
}

export async function command(action) {
  try {
    return { code: 0, body: await action() };
  } catch (e) {
    return { code: e.exitCode ?? 1, body: e.body ?? { error: e.message ?? 'Command failed' } };
  }
}

export async function runCli(url, action) {
  if (!process.argv[1] || url !== pathToFileURL(process.argv[1]).href) return;
  loadDotEnv();
  const args = process.argv.slice(2);
  const { code, body } = await action(args);
  const json = args.includes('--json');
  const print = json || !code ? console.log : console.error;
  print(JSON.stringify(body, (_, v) => typeof v === 'bigint' ? Number(v) : v, json ? 0 : 2));
  process.exitCode = code;
}
