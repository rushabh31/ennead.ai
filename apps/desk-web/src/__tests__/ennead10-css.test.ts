import { createHash } from 'node:crypto';
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const sha = (text: string) => createHash('sha256').update(text).digest('hex');
const REF = '../../docs/design/ennead-v10-reference.html';
const REF8 = '../../docs/design/ennead-v8-reference.html';

const styleBlock = (file: string): string => {
  const html = readFileSync(file, 'utf8');
  const open = html.indexOf('<style>\n');
  const close = html.indexOf('</style>');
  expect(open).toBeGreaterThan(-1);
  expect(close).toBeGreaterThan(open);
  return html.slice(open + '<style>\n'.length, close);
};

// ennead10.css must stay a byte-for-byte copy of the v10 reference mock's <style> block.
test('ennead10.css is the v10 reference stylesheet, unedited', () => {
  expect(sha(readFileSync('src/styles/ennead10.css', 'utf8'))).toBe(sha(styleBlock(REF)));
});

test('the v10 reference mock itself has not changed', () => {
  expect(sha(readFileSync(REF, 'utf8'))).toBe('a2e13b0dd205a148dcc30f7cca20d72bdfa201c015e7fd90a75a4c4d9756a6ea');
});

// ennead8.css stays on disk, unedited and unimported, as the history of the v8 port
test('ennead8.css is still the v8 reference stylesheet, unedited', () => {
  expect(sha(readFileSync('src/styles/ennead8.css', 'utf8'))).toBe(sha(styleBlock(REF8)));
  expect(sha(readFileSync(REF8, 'utf8'))).toBe('41c90a0e0451aa49394f671183791da7819a890221c97d2d687623d4924c1863');
});

function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return name === '__tests__' ? [] : sources(path);
    return /\.(ts|tsx)$/.test(name) ? [path] : [];
  });
}

test('only ennead10.css is imported, once, from main.tsx', () => {
  const retired = /styles\/(ennead|ennead7|ennead8|vector)\.css/;
  const offenders = sources('src').filter((file) => retired.test(readFileSync(file, 'utf8')));
  expect(offenders).toEqual([]);
  const main = readFileSync('src/main.tsx', 'utf8');
  expect(main.match(/import\s+['"]\.\/styles\/ennead10\.css['"]/g)).toHaveLength(1);
});

test('index.html carries the Ennead AI title, the inline favicon and the Sora font', () => {
  const html = readFileSync('index.html', 'utf8');
  expect(html).toContain('<title>Ennead AI</title>');
  expect(html).toContain('<link rel="icon" href="data:image/svg+xml,');
  expect(html).toContain('family=Sora:wght@600;700');
});
