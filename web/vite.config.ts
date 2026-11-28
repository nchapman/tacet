import { writeFileSync } from "node:fs";
import path from "node:path";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";

function preserveGitkeep(outDir: string): Plugin {
  return {
    name: "preserve-gitkeep",
    closeBundle() {
      writeFileSync(path.join(outDir, ".gitkeep"), "");
    },
  };
}

export default defineConfig(({ mode }) => {
  const standalone = mode === "standalone";
  const outDir = path.resolve(import.meta.dirname, standalone ? "../desktop/dist" : "dist");
  return {
    plugins: standalone
      ? [react(), tailwindcss()]
      : [react(), tailwindcss(), preserveGitkeep(outDir)],
    resolve: { alias: { "@": path.resolve(import.meta.dirname, "src") } },
    server: standalone
      ? undefined
      : {
          proxy: {
            "/api": { target: "http://127.0.0.1:4320", changeOrigin: true },
            "/media": { target: "http://127.0.0.1:4320", changeOrigin: true },
            "/upnp": { target: "http://127.0.0.1:4320", changeOrigin: true },
          },
        },
    build: { outDir, emptyOutDir: true },
  };
});
