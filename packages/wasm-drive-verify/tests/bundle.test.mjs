import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import {
  existsSync, mkdtempSync, mkdirSync, readdirSync, rmSync, writeFileSync,
} from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import test from 'node:test';

const require = createRequire(import.meta.url);
const packageDir = join(dirname(fileURLToPath(import.meta.url)), '..');
const ts = require('typescript');
const {
  MODULES, assignModules, exportedFunctions, moduleSource, wasmSource,
} = require('../scripts/bundle.cjs');

// A consumer of every entry point. Each `@ts-expect-error` fails the check where its line compiles.
const TYPE_CHECK = `
import { init, verifyContractBytes as fromIndex } from 'wasm-drive-verify';
import { verifyContractBytes } from 'wasm-drive-verify/contract';
import { verifyFullIdentityByIdentityId } from 'wasm-drive-verify/identity';
${Object.keys(MODULES).map((module) => `import * as ${module} from 'wasm-drive-verify/${module}';`).join('\n')}
import * as raw from 'wasm-drive-verify/raw';

export async function check(): Promise<void> {
  await init();
  const proof = new Uint8Array([1, 2, 3]);
  const result: ReturnType<typeof raw.verifyContractBytes> = await verifyContractBytes(
    proof, undefined, false, false, new Uint8Array(32), 16,
  );
  const fromIndexResult: Promise<typeof result> = fromIndex(proof, undefined, false, false, new Uint8Array(32), 16);
  const loaded: unknown[] = [fromIndexResult, verifyFullIdentityByIdentityId, ${Object.keys(MODULES).join(', ')}];

  // @ts-expect-error a wrapper takes its binding's arguments
  await verifyContractBytes('not bytes');
  // @ts-expect-error a wrapper returns a promise of its binding's result
  const notAwaited: typeof result = verifyContractBytes(proof, undefined, false, false, new Uint8Array(32), 16);
  loaded.push(notAwaited);
}
`;

function temporaryDirectory(prefix) {
  return mkdtempSync(join(tmpdir(), prefix));
}

test('a wrapper calls the binding of the same name with every argument once the wasm is loaded', async () => {
  const functions = exportedFunctions([
    'export function verifyOne(proof, id, platform_version) {',
    'export function verifyTwo(proof) {',
  ].join('\n'));
  assert.deepEqual([...functions.keys()], ['verifyOne', 'verifyTwo']);

  const directory = temporaryDirectory('wdv-wrapper-');
  try {
    mkdirSync(join(directory, 'dist'));
    writeFileSync(join(directory, 'package.json'), '{"type":"module"}');
    // A binding refuses to run before `init` has resolved
    writeFileSync(join(directory, 'dist/wasm.js'), [
      'export const calls = [];',
      'let loaded;',
      'export default function init() { loaded ??= new Promise((resolve) => { setTimeout(() => { loaded = true; resolve(); }, 5); }); return loaded; }',
      "const ready = () => { if (loaded !== true) throw new Error('called before the wasm loaded'); };",
      "export function verifyOne(...args) { ready(); calls.push(['verifyOne', args]); return args; }",
      "export function verifyTwo(...args) { ready(); if (args[0] === 'bad') throw new Error('binding refused'); calls.push(['verifyTwo', args]); return args; }",
    ].join('\n'));
    writeFileSync(join(directory, 'dist/module.js'), moduleSource(['verifyOne', 'verifyTwo'], functions));

    const facade = await import(pathToFileURL(join(directory, 'dist/module.js')));
    const binding = await import(pathToFileURL(join(directory, 'dist/wasm.js')));
    assert.equal(facade.verifyOne.length, 3);
    assert.equal(facade.verifyTwo.length, 1);
    assert.deepEqual(await facade.verifyOne(1, undefined, 16), [1, undefined, 16]);
    assert.deepEqual(await facade.verifyTwo(2), [2]);
    await assert.rejects(facade.verifyTwo('bad'), /binding refused/);
    assert.deepEqual(binding.calls, [['verifyOne', [1, undefined, 16]], ['verifyTwo', [2]]]);
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test('init loads the wasm once for every call in flight, and again after a load that failed', async () => {
  const directory = temporaryDirectory('wdv-init-');
  try {
    mkdirSync(join(directory, 'dist/raw'), { recursive: true });
    writeFileSync(join(directory, 'package.json'), '{"type":"module"}');
    // The raw glue's `init`, slow enough for calls to overlap, failing on its first load
    writeFileSync(join(directory, 'dist/raw/wasm_drive_verify.js'), [
      'export let loads = 0;',
      'export default async function init(input) {',
      '  loads += 1;',
      '  await new Promise((resolve) => { setTimeout(resolve, 5); });',
      "  if (loads === 1) throw new Error('load failed');",
      '  return { input };',
      '}',
      "export function initSync() { throw new Error('a call with an input loads asynchronously'); }",
    ].join('\n'));
    writeFileSync(join(directory, 'dist/wasm.js'), wasmSource(''));
    const { default: init } = await import(pathToFileURL(join(directory, 'dist/wasm.js')));
    const raw = await import(pathToFileURL(join(directory, 'dist/raw/wasm_drive_verify.js')));

    // Two calls in flight share the one load, and its failure
    const failed = await Promise.allSettled([init('first'), init('second')]);
    assert.deepEqual(failed.map(({ status }) => status), ['rejected', 'rejected']);
    assert.equal(raw.loads, 1);

    // The next calls load again, once, whatever input each names
    const [first, second] = await Promise.all([init('first'), init('second')]);
    assert.equal(first, second);
    assert.deepEqual(first, { input: 'first' });
    assert.equal(await init(), first);
    assert.equal(raw.loads, 2);
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test('a function the glue exports and no module holds stops the bundle', () => {
  const functions = new Map([
    ['verifyContract', ['proof']],
    ['verifySomethingNew', ['proof']],
  ]);
  assert.throws(
    () => assignModules(functions, join(packageDir, 'src')),
    /verifySomethingNew/,
  );
});

test('every source directory with bindings belongs to a module', () => {
  const inModules = new Set(Object.values(MODULES).flat());
  const directories = readdirSync(join(packageDir, 'src'), { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    .map((entry) => entry.name);
  // utils holds result types and helpers, and no binding of its own
  const unheld = directories.filter((directory) => !inModules.has(directory) && directory !== 'utils');
  assert.deepEqual(unheld, []);
});

// The package as npm publishes it: built (yarn build), packed, installed, and imported by its
// documented names. The wasm build is long, so a local run without dist/ skips this; CI, which
// builds every package first, never does.
test('the packed package imports by every documented name and calls into the wasm', {
  skip: !existsSync(join(packageDir, 'dist/index.js')) && !process.env.CI && 'dist/ is not built: run yarn build',
}, () => {
  const directory = temporaryDirectory('wdv-packed-');
  try {
    // Packed as the release packs it (yarn workspaces foreach pack)
    const tarball = join(directory, 'package.tgz');
    execFileSync('yarn', ['pack', '--out', tarball], { cwd: packageDir, stdio: 'ignore' });
    const installed = join(directory, 'node_modules/wasm-drive-verify');
    mkdirSync(installed, { recursive: true });
    execFileSync('tar', ['-xzf', tarball, '-C', installed, '--strip-components=1']);
    writeFileSync(join(directory, 'package.json'), '{"type":"module"}');
    const entries = ['', ...Object.keys(MODULES), 'raw'].map((module) => (module ? `wasm-drive-verify/${module}` : 'wasm-drive-verify'));
    writeFileSync(join(directory, 'check.mjs'), `
import { existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const entries = ${JSON.stringify(entries)};
for (const entry of entries) {
  const loaded = await import(entry);
  if (Object.keys(loaded).length === 0) throw new Error(entry + ' exports nothing');
}
const refused = (error) => {
  if (!String(error).includes('Verification failed')) throw error;
};
const proof = [new Uint8Array([1, 2, 3]), undefined, false, false, new Uint8Array(32), 16];

// A module's function initializes the wasm on its first call
const { verifyContractBytes } = await import('wasm-drive-verify/contract');
await verifyContractBytes(...proof).then(() => { throw new Error('expected the proof to be refused'); }, refused);

// The raw bindings share the instance the package initialized, and are called synchronously
const { init } = await import('wasm-drive-verify');
await init();
const raw = await import('wasm-drive-verify/raw');
try {
  raw.verifyContractBytes(...proof);
  throw new Error('expected the proof to be refused');
} catch (error) {
  refused(error);
}
if (!existsSync(fileURLToPath(import.meta.resolve('wasm-drive-verify/raw/wasm_drive_verify_bg.wasm')))) {
  throw new Error('the raw wasm is not packed');
}
console.log('ok');
`);
    const output = execFileSync('node', ['check.mjs'], { cwd: directory, encoding: 'utf8' });
    assert.equal(output.trim(), 'ok');

    // The declarations, as a TypeScript project resolving like Node does reads them
    writeFileSync(join(directory, 'check.ts'), TYPE_CHECK);
    const program = ts.createProgram([join(directory, 'check.ts')], {
      module: ts.ModuleKind.NodeNext,
      moduleResolution: ts.ModuleResolutionKind.NodeNext,
      target: ts.ScriptTarget.ES2022,
      strict: true,
      noEmit: true,
      types: [],
    });
    const diagnostics = ts.getPreEmitDiagnostics(program)
      .map((diagnostic) => ts.flattenDiagnosticMessageText(diagnostic.messageText, '\n'));
    assert.deepEqual(diagnostics, []);
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});
