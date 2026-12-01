import { describe, expect, it } from 'vitest';

const sources = import.meta.glob(['../../mocks/*.ts', '../../mocks/handlers/*.ts', '!../../mocks/legacy.ts'], { query: '?raw', import: 'default', eager: true }) as Record<string, string>;

describe('mock server money', () => {
  it('does not use float arithmetic on money (integer cents only)', () => {
    const files = Object.keys(sources);
    expect(files.length).toBeGreaterThan(8);
    for (const [file, text] of Object.entries(sources)) {
      const code = text.replace(/\/\*[\s\S]*?\*\//g, '').replace(/\/\/.*$/gm, '');
      // the illustrative equity series in fixture.ts is the single documented float
      const forbidden = file.endsWith('/money.ts') ? /\.toFixed\(|parseFloat\(|Math\.round\(/ : file.endsWith('/fixture.ts') ? /\.toFixed\(|parseFloat\(|\/ 100\b(?!0)/ : /\.toFixed\(|parseFloat\(|Math\.round\(|\/ 100\b(?!0)/;
      expect(code, file).not.toMatch(forbidden);
    }
  });
});
