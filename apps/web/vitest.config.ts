import { fileURLToPath, URL } from "node:url";
import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  resolve: {
    alias: {
      "@": fileURLToPath(new URL("./src", import.meta.url)),
    },
  },
  test: {
    environment: "jsdom",
    globals: true,
    // Timestamps follow the browser's zone when none is chosen; pin it so tests read the same
    // everywhere (CI runs in UTC already).
    env: { TZ: "UTC" },
    setupFiles: ["./src/test-setup.ts"],
    include: ["src/**/*.{test,spec}.{ts,tsx}"],
    exclude: ["e2e/**", "node_modules/**", "dist/**"],
    coverage: {
      provider: "v8",
      reporter: ["text", "json-summary", "lcov"],
      include: ["src/**/*.{ts,tsx}"],
      exclude: [
        "src/**/*.stories.{ts,tsx}",
        "src/**/*.test.{ts,tsx}",
        "src/**/*.spec.{ts,tsx}",
        "src/test-setup.ts",
        "src/api/generated/**",
        "src/main.tsx",
        // Registry source installed by `shadcn add`, not written here. The lens and SVG
        // refraction are switched off. The 85% line gate is unchanged and still covers the app.
        "src/components/glassyui/**",
      ],
      thresholds: {
        lines: 85,
      },
    },
  },
});
