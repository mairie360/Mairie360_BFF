const js = require('@eslint/js');
const tseslint = require('typescript-eslint');
const globals = require('globals');

/** @type {import('eslint').Linter.FlatConfig[]} */
module.exports = [
  // 🔸 Ignorer les fichiers qui ne doivent pas être parsés
  {
    ignores: [
      'dist/',
      'node_modules/',
      'coverage/',
      'cicd-repo/',
      'eslint.config.cjs',
      '.eslintrc.js',
      'jest.config.ts',
      'scripts/export-swagger.ts',
      'load-test.js',
      'perf/**'
    ],
  },
  {
    // The WebSocket journey of the integration stack runs on plain Node (global WebSocket, fetch).
    files: ['tests/websocket/**/*.mjs'],
    languageOptions: { globals: { ...globals.node } },
  },
  js.configs.recommended,
  ...tseslint.configs.recommended,
  {
    files: ['src/**/*.ts'], // ✅ On limite ESLint aux fichiers sources TypeScript
    languageOptions: {
      globals: {
        ...globals.node,
        ...globals.jest,
      },
      parserOptions: {
        project: './tsconfig.json',
        tsconfigRootDir: __dirname,
      },
    },
    rules: {
      '@typescript-eslint/no-explicit-any': 'error',
      '@typescript-eslint/explicit-function-return-type': 'off',
      '@typescript-eslint/no-unused-vars': ['warn', { argsIgnorePattern: '^_' }],
      'no-console': 'off',
      // Independent upstream calls start together (MAIR-525): a sequential loop must say why in a comment.
      'no-await-in-loop': 'error',
    },
  },
];
