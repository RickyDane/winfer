import { readFileSync, readdirSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";
import type { Plugin } from "vite";

/** What pdf.js fetches when a PDF needs it, under `pdfjs-<version>/` (the service worker keeps files by URL for good). */
function pdfjsAssets(): Plugin {
  const from = dirname(createRequire(import.meta.url).resolve("pdfjs-dist/package.json"));
  const { version } = JSON.parse(readFileSync(join(from, "package.json"), "utf8")) as { version: string };
  // quickjs runs scripts in PDFs, which the phone doesn't.
  const files = ["cmaps", "standard_fonts", "wasm", "iccs"].flatMap((dir) => readdirSync(join(from, dir)).filter((f) => !f.startsWith("quickjs")).map((f) => `${dir}/${f}`));
  return {
    name: "pdfjs-assets",
    generateBundle() {
      for (const f of files) this.emitFile({ type: "asset", fileName: `pdfjs-${version}/${f}`, source: readFileSync(join(from, f)) });
    },
    configureServer(server) {
      server.middlewares.use(`/pdfjs-${version}`, (req, res, next) => {
        const f = files.find((x) => `/${x}` === req.url?.split("?")[0]);
        if (!f) return next();
        if (f.endsWith(".wasm")) res.setHeader("Content-Type", "application/wasm");
        if (f.endsWith(".js")) res.setHeader("Content-Type", "text/javascript");
        res.end(readFileSync(join(from, f)));
      });
    },
  };
}

// Served at the relay Worker's origin root; relative base keeps the build portable.
export default defineConfig({
  base: "./",
  plugins: [react(), pdfjsAssets()],
  // ../src/features/providers/logos.ts is shared with the desktop app.
  server: { host: true, port: 5180, fs: { allow: [".", "../src/features/providers"] } },
  build: { outDir: "dist", emptyOutDir: true },
  test: { environment: "node", include: ["src/**/*.test.ts"] },
});
