/// <reference types="vitest/config" />
import react from '@vitejs/plugin-react';
import { execSync } from 'node:child_process';
import { defineConfig, loadEnv } from 'vite';

const api = 'http://127.0.0.1:8080';

function gitSha(): string {
  try {
    return execSync('git rev-parse --short HEAD', { stdio: ['ignore', 'pipe', 'ignore'] }).toString().trim() || 'unknown';
  } catch {
    return 'unknown';
  }
}

export default defineConfig(({ mode }) => ({
  // identifies the served bundle (commit, build time, mock or real); read by src/main.tsx
  define: {
    __DESK_BUILD__: JSON.stringify({
      sha: gitSha(),
      at: new Date().toISOString(),
      mock: (process.env.VITE_MOCK ?? loadEnv(mode, process.cwd(), 'VITE_').VITE_MOCK) === '1',
    }),
  },
  plugins: [react()],
  server: {
    proxy: { '/v1': api, '/setup': api },
    // mocks and tests import contracts/ from the repository root
    fs: { allow: ['../..'] },
  },
  test: {
    environment: 'jsdom',
    globals: true,
    include: ['src/**/*.test.{ts,tsx}'],
  },
}));
