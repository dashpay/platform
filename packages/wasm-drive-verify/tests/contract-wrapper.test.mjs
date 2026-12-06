import assert from 'node:assert/strict';
import {
  mkdtemp, readFile, readdir, writeFile, mkdir, rm,
} from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import test from 'node:test';

// The functions a source directory exports through wasm-bindgen, by the name JavaScript
// imports them under, with how many parameters each takes.
async function bindingsOf(directory) {
  const bindings = new Map();
  const root = new URL(`../src/${directory}/`, import.meta.url);
  for (const file of await readdir(root)) {
    if (file.endsWith('.rs')) {
      const source = await readFile(new URL(file, root), 'utf8');
      const exported = /#\[wasm_bindgen\(js_name = "(\w+)"\)\]\s*pub fn \w+\(([^)]*)\)/g;
      for (const [, name, parameters] of source.matchAll(exported)) {
        bindings.set(name, parameters.split(',').filter((parameter) => parameter.trim()).length);
      }
    }
  }
  return bindings;
}

// Each wrapper of a facade module forwards its arguments, in order, to the binding exported
// under its own name, and takes as many as that binding does. The mock exports the names the
// Rust source exports and no other, so a wrapper importing a name the bindings do not have
// fails to load here as it does against the built package.
async function assertForwards(module, directory) {
  const script = await readFile(new URL('../scripts/build-modules.sh', import.meta.url), 'utf8');
  const source = script.match(new RegExp(`cat > dist/${module}\\.js << 'EOF'\\n([\\s\\S]*?)\\nEOF`))[1];
  const bindings = await bindingsOf(directory);
  assert.ok(bindings.size > 0);
  const mock = `
export const calls = [];
export let inits = 0;
export default async function init() { inits += 1; }
${[...bindings.keys()].map((name) => `export function ${name}(...args) { calls.push(['${name}', args]); return args; }`).join('\n')}
`;
  const temporary = await mkdtemp(join(tmpdir(), `${module}-wrapper-`));
  try {
    await mkdir(join(temporary, 'pkg'));
    await mkdir(join(temporary, 'dist'));
    await writeFile(join(temporary, 'package.json'), '{"type":"module"}');
    await writeFile(join(temporary, 'pkg/wasm_drive_verify.js'), mock);
    await writeFile(join(temporary, `dist/${module}.js`), source);
    const facade = await import(pathToFileURL(join(temporary, `dist/${module}.js`)));
    const binding = await import(pathToFileURL(join(temporary, 'pkg/wasm_drive_verify.js')));
    assert.deepEqual(Object.keys(facade).sort(), [...bindings.keys()].sort());
    for (const [name, parameters] of bindings) {
      assert.equal(facade[name].length, parameters, `${name} takes ${parameters} arguments`);
      const args = Array.from({ length: parameters }, (_, position) => ({ name, position }));
      assert.deepEqual(await facade[name](...args), args);
      assert.deepEqual(binding.calls.at(-1), [name, args]);
    }
    assert.equal(binding.inits, 1);
    assert.equal(binding.calls.length, bindings.size);
  } finally {
    await rm(temporary, { recursive: true, force: true });
  }
}

test('contract module forwards every argument to the binding of the same name', async () => {
  const bindings = await bindingsOf('contract');
  for (const name of [
    'verifyContractBytes',
    'verifyContractHistoryBytes',
    'verifyContractsByRangeBytes',
    'dataContractFromProvedBytes',
    'dataContractFromProvedRangeRow',
  ]) {
    assert.ok(bindings.has(name), name);
  }
  await assertForwards('contract', 'contract');
});

test('transitions module forwards every argument to the binding of the same name', async () => {
  const bindings = await bindingsOf('state_transition');
  assert.ok(bindings.has('verifyStateTransitionProofRootBeforeContractBuild'));
  await assertForwards('transitions', 'state_transition');
});
