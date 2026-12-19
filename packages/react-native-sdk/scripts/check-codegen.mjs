#!/usr/bin/env node
// Runs React Native's codegen on src/NativeDashSdk.ts for iOS and Android,
// without a host app, and checks that both outputs declare every method of
// the spec and the onEvent emitter. Output goes to .codegen/ (git-ignored).
//
// iOS runs the script CocoaPods runs (generate-codegen-artifacts.js).
// Android runs the two steps the React Native Gradle plugin runs: the schema
// (combine-js-to-schema-cli.js) and the specs (generate-specs-cli.js) with
// the library name and Java package from package.json's codegenConfig.
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, rmSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const out = path.join(root, '.codegen');
const rn = path.join(root, 'node_modules', 'react-native');
const codegenCli = path.join(root, 'node_modules', '@react-native', 'codegen', 'lib', 'cli');
const pkg = JSON.parse(readFileSync(path.join(root, 'package.json'), 'utf8'));
const { name: libraryName, jsSrcsDir, android } = pkg.codegenConfig;

function run(script, args) {
  execFileSync(process.execPath, [script, ...args], { cwd: root, stdio: 'inherit' });
}

function methodNames() {
  const spec = readFileSync(path.join(root, jsSrcsDir, 'NativeDashSdk.ts'), 'utf8');
  const body = spec.slice(spec.indexOf('export interface Spec'));
  return [...body.matchAll(/^ {2}([a-zA-Z]+)\(/gm)].map((match) => match[1]);
}

function expectAll(file, needles) {
  const text = readFileSync(file, 'utf8');
  const missing = needles.filter((needle) => !text.includes(needle));
  if (missing.length > 0) {
    throw new Error(`${path.relative(root, file)} lacks: ${missing.join(', ')}`);
  }
}

rmSync(out, { recursive: true, force: true });
const methods = methodNames();
if (methods.length === 0) {
  throw new Error('found no methods in the Spec interface');
}

// iOS
run(path.join(rn, 'scripts', 'generate-codegen-artifacts.js'), [
  '--path', '.', '--targetPlatform', 'ios', '--outputPath', '.codegen/ios', '--source', 'library',
]);
const iosHeader = path.join(out, 'ios', 'build', 'generated', 'ios', 'ReactCodegen', libraryName, `${libraryName}.h`);
expectAll(iosHeader, ['@protocol NativeDashSdkSpec', '- (void)emitOnEvent:', ...methods.map((m) => `- (void)${m}`)]);

// Android
mkdirSync(path.join(out, 'android'), { recursive: true });
const schema = path.join(out, 'android', 'schema.json');
run(path.join(codegenCli, 'combine', 'combine-js-to-schema-cli.js'), [
  '--platform', 'android', '--libraryName', libraryName, schema, jsSrcsDir,
]);
const androidOut = path.join(out, 'android', 'generated');
run(path.join(rn, 'scripts', 'generate-specs-cli.js'), [
  '--platform', 'android',
  '--schemaPath', schema,
  '--outputDir', androidOut,
  '--libraryName', libraryName,
  '--javaPackageName', android.javaPackageName,
  '--libraryType', 'modules',
]);
const javaSpec = path.join(
  androidOut,
  'java',
  ...android.javaPackageName.split('.'),
  'NativeDashSdkSpec.java',
);
if (!existsSync(javaSpec)) {
  throw new Error(`missing ${path.relative(root, javaSpec)}`);
}
expectAll(javaSpec, [
  `package ${android.javaPackageName};`,
  'protected final void emitOnEvent(ReadableMap value)',
  ...methods.map((m) => ` ${m}(`),
]);
expectAll(path.join(androidOut, 'jni', 'CMakeLists.txt'), [`react_codegen_${libraryName}`]);

console.log(`codegen check passed: ${methods.length} methods and onEvent on iOS and Android`);
