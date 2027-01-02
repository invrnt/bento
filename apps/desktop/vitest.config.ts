import { defineConfig } from "vitest/config";

export default defineConfig({
  test: {
    environment: "node",
    include: ["tests/**/*.test.ts"],
    clearMocks: true,
    restoreMocks: true,
    // Windows runners stall for seconds at a time: 5 s (the default) timed out there on tests that take milliseconds.
    testTimeout: 20_000,
  },
});
