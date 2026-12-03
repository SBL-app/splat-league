import { defineConfig } from "vitest/config";

// ponytail: each createTestDb boots PGlite + migrations (~2s); raise timeout rather than share a DB across tests.
export default defineConfig({ test: { include: ["src/**/*.test.ts"], testTimeout: 30_000 } });
