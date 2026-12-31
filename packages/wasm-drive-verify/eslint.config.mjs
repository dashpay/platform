import baseConfig from '../../eslint/base.mjs';

export default [
  ...baseConfig,
  {
    files: ['**/*.cjs'],
    languageOptions: {
      sourceType: 'commonjs',
    },
  },
  {
    ignores: ['dist/**', 'pkg/**', 'node_modules/**'],
  },
];
