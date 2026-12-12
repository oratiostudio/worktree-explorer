import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { readFileSync } from "node:fs";

const tauriConf = JSON.parse(readFileSync(new URL("./src-tauri/tauri.conf.json", import.meta.url), "utf8"));

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: { port: 1420, strictPort: true, watch: { ignored: ["**/src-tauri/**"] } },
  // `npm run build && npx vite preview` serves the production bundle with the same CSP the desktop app
  // enforces, so a policy violation shows up in a normal browser console.
  preview: { port: 4173, headers: { "Content-Security-Policy": tauriConf.app.security.csp } },
  build: { chunkSizeWarningLimit: 4000 },
  test: { environment: "node", include: ["src/**/*.test.ts"] },
});
