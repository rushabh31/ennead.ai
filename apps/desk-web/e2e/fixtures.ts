import { test as base } from '@playwright/test';
import type { Target } from './env';

/** `target` is set per project in playwright.config.ts: which build the flow / a11y spec runs against. */
export const test = base.extend<{ target: Target }>({
  target: ['ref', { option: true }],
});
export { expect } from '@playwright/test';
