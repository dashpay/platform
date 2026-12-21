#!/usr/bin/env node
// Runs React Native's codegen on every spec (src/Native*.ts) for iOS and
// Android, without a host app, and checks that both outputs declare every
// method and every event emitter of each spec, and that every module is
// registered: in codegenConfig.ios.modulesProvider for iOS, by its Objective-C
// class, and in DashSdkPackage's table for Android. Output goes to .codegen/
// (git-ignored).
//
// iOS runs the script CocoaPods runs (generate-codegen-artifacts.js).
// Android runs the two steps the React Native Gradle plugin runs: the schema
// (combine-js-to-schema-cli.js) and the specs (generate-specs-cli.js) with
// the library name and Java package from package.json's codegenConfig.
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const out = path.join(root, '.codegen');
const rn = path.join(root, 'node_modules', 'react-native');
const codegenCli = path.join(root, 'node_modules', '@react-native', 'codegen', 'lib', 'cli');
const pkg = JSON.parse(readFileSync(path.join(root, 'package.json'), 'utf8'));
const { name: libraryName, jsSrcsDir, android, ios } = pkg.codegenConfig;
const kotlinDir = path.join(root, 'android', 'src', 'main', 'java', ...android.javaPackageName.split('.'));

function run(script, args) {
  execFileSync(process.execPath, [script, ...args], { cwd: root, stdio: 'inherit' });
}

/** Each spec file's module name, methods and emitters, as tests/helpers/specs.ts reads them. */
function readSpecs() {
  const files = readdirSync(path.join(root, jsSrcsDir)).filter((file) => /^Native[A-Za-z]+\.ts$/.test(file)).sort();
  return files.map((file) => {
    const text = readFileSync(path.join(root, jsSrcsDir, file), 'utf8');
    const start = text.indexOf('export interface Spec');
    if (start < 0) {
      throw new Error(`${file} has no Spec interface`);
    }
    const body = text.slice(start);
    const module = /TurboModuleRegistry\.getEnforcing<Spec>\('([A-Za-z]+)'\)/.exec(text)?.[1];
    if (module === undefined) {
      throw new Error(`${file} has no TurboModuleRegistry.getEnforcing<Spec>('<name>')`);
    }
    const spec = {
      file,
      module,
      // Codegen names the protocol and the Java class after the file.
      specName: file.replace(/\.ts$/, 'Spec'),
      methods: [...body.matchAll(/^ {2}([a-zA-Z][a-zA-Z0-9]*)\(/gm)].map((match) => match[1]),
      emitters: [...body.matchAll(/^ {2}readonly ([a-zA-Z][a-zA-Z0-9]*): CodegenTypes\.EventEmitter</gm)].map((match) => match[1]),
    };
    if (spec.methods.length === 0) {
      throw new Error(`${file} declares no methods`);
    }
    return spec;
  });
}

/** The emit method codegen generates for an emitter property: `onEvent` gives `emitOnEvent`. */
function emitName(emitter) {
  return `emit${emitter[0].toUpperCase()}${emitter.slice(1)}`;
}

function expectAll(label, text, needles) {
  const missing = needles.filter((needle) => !text.includes(needle));
  if (missing.length > 0) {
    throw new Error(`${label} lacks: ${missing.join(', ')}`);
  }
}

/** The text from `start` to the first `end` after it. */
function section(text, start, end, label) {
  const from = text.indexOf(start);
  if (from < 0) {
    throw new Error(`${label} lacks ${start}`);
  }
  const to = text.indexOf(end, from);
  return text.slice(from, to < 0 ? undefined : to);
}

rmSync(out, { recursive: true, force: true });
const specs = readSpecs();
if (specs.length === 0) {
  throw new Error(`found no spec in ${jsSrcsDir}`);
}

// Registration
const modules = specs.map((spec) => spec.module);
const provided = Object.keys(ios?.modulesProvider ?? {}).sort();
if (JSON.stringify(provided) !== JSON.stringify([...modules].sort())) {
  throw new Error(
    `codegenConfig.ios.modulesProvider must name exactly the modules ${modules.join(', ')}; it names ${provided.join(', ')}`,
  );
}
const packageTable = readFileSync(path.join(kotlinDir, 'DashSdkPackage.kt'), 'utf8');
for (const spec of specs) {
  if (ios.modulesProvider[spec.module] !== spec.module) {
    throw new Error(`codegenConfig.ios.modulesProvider.${spec.module} must be "${spec.module}"`);
  }
  expectAll(`ios/${spec.module}.mm`, readFileSync(path.join(root, 'ios', `${spec.module}.mm`), 'utf8'), [
    `RCT_EXPORT_MODULE(${spec.module})`,
    `facebook::react::${spec.specName}JSI`,
  ]);
  expectAll('DashSdkPackage.kt', packageTable, [`${spec.specName}.NAME`]);
}

// iOS
run(path.join(rn, 'scripts', 'generate-codegen-artifacts.js'), [
  '--path', '.', '--targetPlatform', 'ios', '--outputPath', '.codegen/ios', '--source', 'library',
]);
const iosHeaderPath = path.join(out, 'ios', 'build', 'generated', 'ios', 'ReactCodegen', libraryName, `${libraryName}.h`);
const iosHeader = readFileSync(iosHeaderPath, 'utf8');
for (const spec of specs) {
  const label = `${path.relative(root, iosHeaderPath)} (${spec.specName})`;
  const protocol = section(iosHeader, `@protocol ${spec.specName} `, '@end', label);
  expectAll(label, protocol, spec.methods.map((m) => `- (void)${m}`));
  if (spec.emitters.length > 0) {
    const base = section(iosHeader, `@interface ${spec.specName}Base `, '@end', label);
    expectAll(label, base, spec.emitters.map((e) => `- (void)${emitName(e)}:`));
  }
  expectAll(label, iosHeader, [`class JSI_EXPORT ${spec.specName}JSI`]);
}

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
for (const spec of specs) {
  const javaSpec = path.join(androidOut, 'java', ...android.javaPackageName.split('.'), `${spec.specName}.java`);
  if (!existsSync(javaSpec)) {
    throw new Error(`missing ${path.relative(root, javaSpec)}`);
  }
  expectAll(path.relative(root, javaSpec), readFileSync(javaSpec, 'utf8'), [
    `package ${android.javaPackageName};`,
    `public static final String NAME = "${spec.module}";`,
    ...spec.emitters.map((e) => `protected final void ${emitName(e)}(`),
    ...spec.methods.map((m) => ` ${m}(`),
  ]);
}
expectAll('CMakeLists.txt', readFileSync(path.join(androidOut, 'jni', 'CMakeLists.txt'), 'utf8'), [
  `react_codegen_${libraryName}`,
]);

const summary = specs
  .map((spec) => `${spec.module}: ${spec.methods.length} methods, ${spec.emitters.length} emitters`)
  .join('; ');
console.log(`codegen check passed on iOS and Android: ${summary}`);
