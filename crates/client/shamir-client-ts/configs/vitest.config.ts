import { defineConfig } from 'vitest/config';

export default defineConfig({
  test: {
    // For the browser platform's argon2-browser; see the setup file.
    setupFiles: ['./configs/vitest.setup.ts'],
    testTimeout: 90_000,
  },
});
