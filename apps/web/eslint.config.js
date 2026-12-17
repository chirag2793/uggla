import js from "@eslint/js";
import tseslint from "typescript-eslint";
import reactHooks from "eslint-plugin-react-hooks";
import jsxA11y from "eslint-plugin-jsx-a11y";
import security from "eslint-plugin-security";

export default tseslint.config(
  {
    ignores: [
      "dist/**",
      "coverage/**",
      "storybook-static/**",
      "playwright-report/**",
      "test-results/**",
      "node_modules/**",
      "src/api/generated/**",
      // Glassy UI registry source, installed by the shadcn CLI; kept close to upstream.
      "src/components/glassyui/**",
      ".storybook/**",
      "eslint.config.js",
      "playwright.config.ts",
      "stryker.config.mjs",
      "vite.config.ts",
      "vitest.config.ts",
      "scripts/*.mjs",
    ],
  },
  js.configs.recommended,
  ...tseslint.configs.strictTypeChecked,
  jsxA11y.flatConfigs.strict,
  security.configs.recommended,
  {
    languageOptions: {
      parserOptions: {
        projectService: true,
        tsconfigRootDir: import.meta.dirname,
      },
    },
    plugins: {
      "react-hooks": reactHooks,
    },
    rules: {
      ...reactHooks.configs.recommended.rules,
      "@typescript-eslint/no-explicit-any": "error",
      "@typescript-eslint/consistent-type-imports": "error",
      "security/detect-object-injection": "off",
      "no-restricted-syntax": [
        "error",
        {
          selector: "JSXAttribute[name.name='dangerouslySetInnerHTML']",
          message: "Use SafeMarkdown component instead of raw dangerouslySetInnerHTML.",
        },
      ],
    },
  },
  {
    files: ["src/components/SafeMarkdown.tsx"],
    rules: {
      "no-restricted-syntax": "off",
    },
  },
  {
    files: ["e2e/**", "scripts/**"],
    rules: {
      "security/detect-non-literal-fs-filename": "off",
    },
  },
  {
    // A plain browser script that runs before the app (see the file). No TypeScript project
    // covers it, so it gets the JavaScript rules; src/__tests__/themeBoot.test.ts runs it.
    files: ["public/**/*.js"],
    ...tseslint.configs.disableTypeChecked,
    languageOptions: {
      sourceType: "script",
      parserOptions: { projectService: false },
      globals: { window: "readonly", document: "readonly" },
    },
  },
);
