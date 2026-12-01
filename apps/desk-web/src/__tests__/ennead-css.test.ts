import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { expect, test } from 'vitest';

const sha = (text: string) => createHash('sha256').update(text).digest('hex');

// ennead.css must stay a byte-for-byte copy of the reference mock's <style> block.
test('ennead.css is the reference stylesheet, unedited', () => {
  const html = readFileSync('../../docs/design/ennead-reference.html', 'utf8');
  const open = html.indexOf('<style>\n');
  const close = html.indexOf('</style>');
  expect(open).toBeGreaterThan(-1);
  expect(close).toBeGreaterThan(open);
  const block = html.slice(open + '<style>\n'.length, close);
  expect(sha(readFileSync('src/styles/ennead.css', 'utf8'))).toBe(sha(block));
});

test('the reference mock itself has not changed', () => {
  expect(sha(readFileSync('../../docs/design/ennead-reference.html', 'utf8'))).toBe(
    'dc7fb18f12dd01487d971110056daf665b2d323227ea3ef878523c7f0ba9701c',
  );
});
