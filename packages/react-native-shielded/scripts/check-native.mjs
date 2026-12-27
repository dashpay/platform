// Run before the package is packed: refuses a package without its native half.
// git does not hold the libraries or the bindings generated for them, so a
// clean checkout packs without complaint and fails in the host's build.
import { existsSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');

const REQUIRED = {
  'npm run build:android': [
    'android/src/main/jniLibs/arm64-v8a/libdashshielded.so',
    'android/src/main/jniLibs/armeabi-v7a/libdashshielded.so',
    'android/src/main/java/uniffi/dash/dash.kt',
  ],
  'npm run build:ios': [
    'ios/vendor/DashShieldedFFI.xcframework/ios-arm64/libdashshielded.a',
    'ios/vendor/DashShieldedFFI.xcframework/ios-arm64-simulator/libdashshielded.a',
    'ios/vendor/dash.swift',
  ],
};

for (const [command, files] of Object.entries(REQUIRED)) {
  const missing = files.filter((file) => !existsSync(path.join(root, file)));
  if (missing.length > 0) {
    console.error(`Missing, run \`${command}\` first:\n  ${missing.join('\n  ')}`);
    process.exitCode = 1;
  }
}
