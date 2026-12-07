import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

const isVitest = Boolean(process.env.VITEST);

export default defineConfig({
  plugins: isVitest ? [react()] : [react(), tailwindcss()],
  server: {
    host: "127.0.0.1",
    port: 5173,
  },
  test: {
    environment: "jsdom",
    globals: true,
    setupFiles: "./vitest.setup.ts",
    // Whole-app renders take several seconds on slow CI runners (macOS Intel); 5 s (the default) timed out there.
    testTimeout: 20_000,
  },
});
