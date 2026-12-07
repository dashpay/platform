import baseConfig from '../../eslint/base.mjs';
import mochaTestConfig from '../../eslint/mocha-tests.mjs';

export default [
  // Global ignores
  {
    ignores: [
      '**/*.d.ts',
      // Type tests are TypeScript that tsd checks (`yarn test:types`), as in js-dash-sdk and
      // wasm-dpp
      'test-d/**',
      'dist/**',
      'node_modules/**',
      'fixtures/**',
    ],
  },
  ...baseConfig,
  mochaTestConfig,
  {
    // Ignore spec files by default, but allow specific ones
    ignores: [
      '**/*.spec.js',
      'tests/**',
    ],
  },
  {
    // Re-include specific test files for linting
    files: [
      'tests/integration/**/*.js',
      'src/plugins/**/*.spec.js',
    ],
  },
];
