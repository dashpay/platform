// Run before the package is packed: refuses a package without its native half,
// or with one built from another version of the library's crate.
//
// git does not hold the libraries, so a clean checkout packs without complaint
// and fails in the host's build. And nothing at run time checks that a library
// has the calls, with the parameters, that the Kotlin and Swift here make: an
// older one would be called wrongly. So the build scripts record what each
// library was built from (`record <target>...`), and this compares it.
//
// That covers `rs-shielded-wallet-ffi`: the calls, what they answer and how they
// class a failure. It does not cover the wallet crates below, which change with
// nearly every commit. A release builds the libraries anew.
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
const FRAMEWORK = 'ios/vendor/DashShieldedFFI.xcframework';

const android = (abi) => ({
  command: 'npm run build:android',
  library: `android/src/main/jniLibs/${abi}/libdashshielded.so`,
});
const ios = (slice) => ({
  command: 'npm run build:ios',
  library: `${FRAMEWORK}/${slice}/libdashshielded.a`,
});
const TARGETS = {
  'arm64-v8a': android('arm64-v8a'),
  'armeabi-v7a': android('armeabi-v7a'),
  'ios-arm64': ios('ios-arm64'),
  'ios-arm64-simulator': ios('ios-arm64-simulator'),
};

const crate = path.join(root, '../rs-shielded-wallet-ffi');

const digest = (...files) => {
  const hash = createHash('sha256');
  files.forEach((file) => hash.update(readFileSync(file)));
  return hash.digest('hex');
};

/** The crate's own source, without its tests. */
const crateSource = () => [
  path.join(crate, 'Cargo.toml'),
  ...readdirSync(path.join(crate, 'src'), { recursive: true })
    .filter((file) => file.endsWith('.rs') && path.basename(file) !== 'tests.rs')
    .sort()
    .map((file) => path.join(crate, 'src', file)),
];

/** The crate as it is now, and the library itself, so that a copied one is noticed. */
const fingerprint = ({ library }) =>
  `${digest(...crateSource())} ${digest(path.join(root, library))}\n`;

const recordOf = (target) => path.join(root, '.native', target);

function problemWith(target) {
  if (!existsSync(path.join(root, TARGETS[target].library))) {
    return 'is missing';
  }
  const record = recordOf(target);
  return existsSync(record) && readFileSync(record, 'utf8') === fingerprint(TARGETS[target])
    ? undefined
    : 'was not built from the rs-shielded-wallet-ffi of this checkout';
}

const [action, ...targets] = process.argv.slice(2);
if (action === 'record') {
  mkdirSync(path.join(root, '.native'), { recursive: true });
  targets.forEach((target) => writeFileSync(recordOf(target), fingerprint(TARGETS[target])));
} else {
  Object.entries(TARGETS).forEach(([target, { command, library }]) => {
    const problem = problemWith(target);
    if (problem) {
      console.error(`${library} ${problem}: run \`${command}\``);
      process.exitCode = 1;
    }
  });
}
