import { fileURLToPath } from "node:url";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { playwright } from "@vitest/browser-playwright";
import { defineConfig } from "vitest/config";

// No development proxy: UI tests must not contact a running Tacet server.
export default defineConfig({
  plugins: [react(), tailwindcss()],
  resolve: { alias: { "@": fileURLToPath(new URL("./src", import.meta.url)) } },
  optimizeDeps: {
    include: [
      "react", "react-dom/client", "react-router", "@radix-ui/react-popover",
      "@radix-ui/react-slider", "@radix-ui/react-switch", "@tauri-apps/api/event",
    ],
  },
  test: {
    include: ["src/**/*.browser.tsx"],
    browser: {
      enabled: true,
      headless: true,
      provider: playwright(),
      instances: [{ browser: "chromium", viewport: { width: 1280, height: 800 } }],
      screenshotFailures: false,
    },
    coverage: {
      provider: "v8",
      reporter: ["text", "html"],
      reportsDirectory: "coverage-browser",
      include: ["src/**/*.{ts,tsx}"],
      exclude: ["src/test/**", "src/**/*.test.{ts,tsx}", "src/**/*.browser.{ts,tsx}", "src/main.tsx", "src/vite-env.d.ts"],
    },
  },
});
