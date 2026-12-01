/** The retired Vector stylesheet is left untouched: it still equals the requirements' reference copy. */
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { expect, test } from 'vitest';

test('the vector stylesheet hash is unchanged', () => {
  const sha = (p: string) => createHash('sha256').update(readFileSync(p)).digest('hex');
  expect(sha('src/styles/vector.css')).toBe(sha('../../docs/requirements/ui-reference/styles.css'));
});
