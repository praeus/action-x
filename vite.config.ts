import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

// Set by `tauri android dev`: the address at which the phone reaches this computer.
const host = process.env.TAURI_DEV_HOST;

export default defineConfig({
  root: "ui",
  plugins: [react()],
  // Keep the errors of Rust on screen.
  clearScreen: false,
  server: {
    // `devUrl` in tauri.conf.json.
    port: 5173,
    strictPort: true,
    host: host || false,
    hmr: host ? { protocol: "ws", host, port: 5174 } : undefined,
  },
  build: {
    sourcemap: !!process.env.TAURI_ENV_DEBUG,
  },
});
