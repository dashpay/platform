// The repository's shared presets (eslint/base.mjs and eslint/typescript.mjs)
// resolve their plugins from the root Yarn install, which this standalone npm
// package does not use, so they cannot be imported from here. This file
// applies the same presets and the same overrides; keep it in step with them.
import { configs, plugins } from 'eslint-config-airbnb-extended';
import globals from 'globals';

const baseOverrides = {
  languageOptions: {
    ecmaVersion: 2022,
    sourceType: 'module',
    parserOptions: {
      ecmaVersion: 2022,
      sourceType: 'module',
    },
    globals: {
      ...globals.node,
      BigInt: 'readonly',
    },
  },
  rules: {
    'no-plusplus': 'off',
    'eol-last': ['error', 'always'],
    'class-methods-use-this': 'off',
    curly: ['warn', 'all'],
    'no-await-in-loop': 'off',
    'no-continue': 'off',
    'no-restricted-syntax': [
      'error',
      {
        selector: 'LabeledStatement',
        message: 'Labels are a form of GOTO; using them makes code confusing.',
      },
      {
        selector: 'WithStatement',
        message: '`with` is disallowed in strict mode.',
      },
    ],
    'import-x/no-relative-packages': 'off',
    'import-x/extensions': 'off',
    'import-x/no-named-as-default': 'off',
    '@stylistic/max-len': ['warn', {
      code: 120,
      ignoreStrings: true,
      ignoreTemplateLiterals: true,
      ignoreUrls: true,
      ignoreRegExpLiterals: true,
      ignoreComments: true,
    }],
    '@stylistic/indent': 'off',
    '@stylistic/brace-style': 'off',
    '@stylistic/max-statements-per-line': 'off',
    '@stylistic/operator-linebreak': 'off',
    '@stylistic/member-delimiter-style': 'off',
    '@stylistic/type-annotation-spacing': 'off',
    '@stylistic/arrow-parens': 'off',
    '@stylistic/arrow-spacing': 'off',
    '@stylistic/semi': 'off',
    '@stylistic/comma-spacing': 'off',
    '@stylistic/comma-dangle': 'off',
    '@stylistic/quote-props': 'off',
    '@stylistic/quotes': 'off',
    '@stylistic/lines-between-class-members': 'off',
    '@stylistic/object-curly-newline': 'off',
    '@stylistic/no-mixed-operators': 'off',
    'prefer-arrow-callback': 'off',
    'prefer-object-has-own': 'off',
    'no-new': 'off',
    'no-restricted-exports': 'off',
    'import-x/newline-after-import': 'off',
    'import-x/no-useless-path-segments': 'off',
    'import-x/no-rename-default': 'off',
    'import-x/namespace': 'off',
    'import-x/prefer-default-export': 'off',
  },
};

const typescriptOverrides = {
  files: ['**/*.ts', '**/*.tsx'],
  rules: {
    'no-return-await': 'off',
    '@typescript-eslint/return-await': 'warn',
    'no-unused-vars': 'off',
    '@typescript-eslint/no-unused-vars': 'warn',
    'no-shadow': 'off',
    '@typescript-eslint/no-shadow': 'error',
    '@typescript-eslint/no-require-imports': 'off',
    '@typescript-eslint/no-explicit-any': 'off',
    '@typescript-eslint/ban-ts-comment': 'off',
    '@typescript-eslint/no-unsafe-function-type': 'off',
    '@typescript-eslint/no-this-alias': 'off',
    '@typescript-eslint/no-namespace': 'off',
    '@typescript-eslint/no-use-before-define': 'off',
    'no-use-before-define': 'off',
    '@typescript-eslint/consistent-indexed-object-style': 'off',
    '@typescript-eslint/consistent-type-definitions': 'off',
    '@typescript-eslint/no-inferrable-types': 'off',
    '@typescript-eslint/array-type': 'off',
    '@typescript-eslint/prefer-function-type': 'off',
    'import-x/extensions': 'off',
    'import-x/no-unresolved': 'off',
    '@stylistic/member-delimiter-style': 'off',
    '@stylistic/type-annotation-spacing': 'off',
  },
};

export default [
  {
    // example/ is a React Native app with its own lint setup (example/eslint.config.mjs).
    ignores: ['node_modules/**', 'lib/**', '.codegen/**', 'android/**', 'ios/**', 'example/**', '**/*.d.ts'],
  },
  plugins.stylistic,
  plugins.importX,
  plugins.node,
  ...configs.base.recommended,
  baseOverrides,
  plugins.typescriptEslint,
  ...configs.base.typescript,
  typescriptOverrides,
  {
    files: ['tests/**/*.ts'],
    languageOptions: {
      globals: globals.jest,
    },
    rules: {
      'import-x/no-extraneous-dependencies': ['error', { devDependencies: true }],
    },
  },
  {
    files: ['scripts/**/*.mjs', '*.config.mjs', '*.config.cjs', 'react-native.config.js'],
    rules: {
      'import-x/no-extraneous-dependencies': ['error', { devDependencies: true }],
      'no-console': 'off',
    },
  },
];
