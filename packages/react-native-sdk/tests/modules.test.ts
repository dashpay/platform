/**
 * The rules that let each area own its own module: every spec in
 * `src/Native*.ts` is registered on both platforms, its method names are
 * unique across specs, and each has an exported function of the same name.
 * A module added without its registration fails here, before a native build.
 */
import { existsSync, readdirSync, readFileSync } from 'fs';
import path from 'path';
import * as api from '../src/index';
import { readSpecs, SUBSCRIPTION_METHODS } from './helpers/specs';

const ROOT = path.join(__dirname, '..');
const KOTLIN = path.join(ROOT, 'android', 'src', 'main', 'java', 'org', 'dashfoundation', 'dashsdk', 'reactnative');

const read = (...parts: string[]) => readFileSync(path.join(...parts), 'utf8');
const specs = readSpecs();

describe('modules', () => {
  it('should find the first module and the wallet module', () => {
    expect(specs.map((spec) => spec.module)).toEqual(expect.arrayContaining(['DashSdk', 'DashSdkWallet']));
  });

  it('should name each module DashSdk<Area> after its spec file, once', () => {
    for (const spec of specs) {
      expect(spec.module).toMatch(/^DashSdk[A-Za-z]*$/);
      expect(spec.file).toBe(`Native${spec.module}.ts`);
    }
    expect(new Set(specs.map((spec) => spec.module)).size).toBe(specs.length);
  });

  // Emitters are left out: every module that sends events declares its own
  // `onEvent`, and `internal/events.ts` fans them in.
  it('should not declare one method name in two specs', () => {
    const names = specs.flatMap((spec) => spec.methods);
    const repeated = names.filter((name, index) => names.indexOf(name) !== index);

    expect(repeated).toStrictEqual([]);
  });

  it('should export a function of the same name for every spec method', () => {
    const missing = specs
      .flatMap((spec) => spec.methods)
      .filter((method) => !SUBSCRIPTION_METHODS.includes(method))
      .filter((method) => typeof (api as Record<string, unknown>)[method] !== 'function');

    expect(missing).toStrictEqual([]);
  });

  it('should map every module to its iOS class in codegenConfig.ios.modulesProvider', () => {
    const pkg = JSON.parse(read(ROOT, 'package.json'));
    const expected = Object.fromEntries(specs.map((spec) => [spec.module, spec.module]));

    expect(pkg.codegenConfig.ios.modulesProvider).toStrictEqual(expected);
  });

  it('should have an iOS class exported under each module name', () => {
    for (const { module } of specs) {
      const header = path.join(ROOT, 'ios', `${module}.h`);
      const implementation = path.join(ROOT, 'ios', `${module}.mm`);
      expect([module, existsSync(header), existsSync(implementation)]).toStrictEqual([module, true, true]);
      expect(read(header)).toMatch(new RegExp(`@interface ${module} : Native${module}SpecBase <Native${module}Spec[,>]`));
      expect(read(implementation)).toContain(`RCT_EXPORT_MODULE(${module})`);
    }
  });

  it('should list every module in the Android package table, with a class extending its spec', () => {
    const table = read(KOTLIN, 'DashSdkPackage.kt');
    const sources = readdirSync(KOTLIN)
      .filter((file) => file.endsWith('.kt'))
      .map((file) => read(KOTLIN, file))
      .join('\n');
    for (const { module } of specs) {
      expect([module, table.includes(`Native${module}Spec.NAME`)]).toStrictEqual([module, true]);
      expect([module, sources.includes(`: Native${module}Spec(`) || sources.includes(`Native${module}Spec(reactContext)`)])
        .toStrictEqual([module, true]);
    }
  });

  it('should re-export every area file from index.ts', () => {
    const index = read(ROOT, 'src', 'index.ts');
    const areaFiles = readdirSync(path.join(ROOT, 'src'))
      .filter((file) => file.endsWith('.ts') && !file.startsWith('Native'))
      .filter((file) => !['index.ts', 'types.ts', 'errors.ts'].includes(file))
      .map((file) => file.replace(/\.ts$/, ''));

    for (const area of areaFiles) {
      expect([area, index.includes(`export * from './${area}';`)]).toStrictEqual([area, true]);
    }
  });
});
