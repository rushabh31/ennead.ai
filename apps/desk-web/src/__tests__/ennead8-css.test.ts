import { createHash } from 'node:crypto';
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const sha = (text: string) => createHash('sha256').update(text).digest('hex');
const REF = '../../docs/design/ennead-v8-reference.html';

// ennead8.css must stay a byte-for-byte copy of the v8 reference mock's <style> block.
test('ennead8.css is the v8 reference stylesheet, unedited', () => {
  const html = readFileSync(REF, 'utf8');
  const open = html.indexOf('<style>\n');
  const close = html.indexOf('</style>');
  expect(open).toBeGreaterThan(-1);
  expect(close).toBeGreaterThan(open);
  const block = html.slice(open + '<style>\n'.length, close);
  expect(sha(readFileSync('src/styles/ennead8.css', 'utf8'))).toBe(sha(block));
});

test('the v8 reference mock itself has not changed', () => {
  expect(sha(readFileSync(REF, 'utf8'))).toBe('41c90a0e0451aa49394f671183791da7819a890221c97d2d687623d4924c1863');
});

function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return name === '__tests__' ? [] : sources(path);
    return /\.(ts|tsx)$/.test(name) ? [path] : [];
  });
}

test('only ennead8.css is imported, once, from main.tsx', () => {
  const retired = /styles\/(ennead|ennead7|vector)\.css/;
  const offenders = sources('src').filter((file) => retired.test(readFileSync(file, 'utf8')));
  expect(offenders).toEqual([]);
  const main = readFileSync('src/main.tsx', 'utf8');
  expect(main.match(/import\s+['"]\.\/styles\/ennead8\.css['"]/g)).toHaveLength(1);
});
