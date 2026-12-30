/**
 * The codegen specs of the package, read from `src/Native*.ts` as codegen
 * reads them: the module name of `TurboModuleRegistry.getEnforcing`, the
 * methods and the event emitters of `interface Spec`.
 */
import { readdirSync, readFileSync } from 'fs';
import path from 'path';

export interface SpecFile {
  /** The file name, `NativeDashSdkWallet.ts`. */
  file: string;
  /** The native module name, `DashSdkWallet`. */
  module: string;
  methods: string[];
  /** The `readonly <name>: CodegenTypes.EventEmitter<...>` properties. */
  emitters: string[];
}

export const SRC = path.join(__dirname, '..', '..', 'src');

/** Reads one spec file. */
export function readSpec(file: string): SpecFile {
  const text = readFileSync(path.join(SRC, file), 'utf8');
  const start = text.indexOf('export interface Spec');
  if (start < 0) {
    throw new Error(`${file} has no Spec interface`);
  }
  const body = text.slice(start);
  const module = /TurboModuleRegistry\.getEnforcing<Spec>\('([A-Za-z]+)'\)/.exec(text)?.[1];
  if (module === undefined) {
    throw new Error(`${file} has no TurboModuleRegistry.getEnforcing<Spec>('<name>')`);
  }
  return {
    file,
    module,
    methods: [...body.matchAll(/^ {2}([a-zA-Z][a-zA-Z0-9]*)\(/gm)].map((match) => match[1]),
    emitters: [...body.matchAll(/^ {2}readonly ([a-zA-Z][a-zA-Z0-9]*): CodegenTypes\.EventEmitter</gm)].map((match) => match[1]),
  };
}

/**
 * Spec methods that no exported function of the same name forwards to: an
 * event subscription's plumbing. `subscribeToEvents` (`platform.ts`)
 * resolves a subscription object rather than native's value, and that
 * object's listener and `remove()` make the other two calls.
 * `tests/subscriptions.test.ts` covers all three.
 */
export const SUBSCRIPTION_METHODS = ['subscribeToEvents', 'acknowledgeSubscriptionEvent', 'cancelSubscription'];

/**
 * The same for the search for post-quantum addresses:
 * `discoverPostQuantumAddresses` (`addresses.ts`) gives native an id of its
 * own and reads the result, and the stop object makes the other call.
 * `tests/post-quantum-discovery.test.ts` covers both.
 */
export const DISCOVERY_METHODS = ['discoverPostQuantumAddresses', 'stopPostQuantumDiscovery'];

/** Every spec method without a forwarding case. */
export const NOT_FORWARDED = [...SUBSCRIPTION_METHODS, ...DISCOVERY_METHODS];

let cached: SpecFile[] | null = null;

/** Every spec of the package, `NativeDashSdk.ts` first. */
export function readSpecs(): SpecFile[] {
  if (cached !== null) {
    return cached;
  }
  const files = readdirSync(SRC).filter((file) => /^Native[A-Za-z]+\.ts$/.test(file)).sort();
  cached = ['NativeDashSdk.ts', ...files.filter((file) => file !== 'NativeDashSdk.ts')].map(readSpec);
  return cached;
}

/** The module whose spec declares `method`; methods are unique across specs. */
export function moduleOfMethod(method: string): string {
  const owners = readSpecs().filter((spec) => spec.methods.includes(method));
  if (owners.length !== 1) {
    throw new Error(`${method} is declared by ${owners.length} specs`);
  }
  return owners[0].module;
}
