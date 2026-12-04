import { defineConfig } from "vitest/config";

// ponytail: chaque createTestDb démarre PGlite + migrations (~2 s) ; timeout relevé comme dans packages/db.
export default defineConfig({
  test: { include: ["app/**/*.test.{ts,tsx}"], environment: "node", testTimeout: 30_000 },
});
