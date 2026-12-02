/**
 * Starts, on 127.0.0.1 with ephemeral ports:
 *  - a static server that serves docs/design/ennead-v10-reference.html byte for byte
 *  - the app (Vite dev server, VITE_MOCK=1) unless PARITY_SUBJECT=ref or PARITY_APP_URL is given
 * The URLs reach the workers through process.env.
 */
import { createServer, type Server } from 'node:http';
import { readFileSync } from 'node:fs';
import type { AddressInfo } from 'node:net';
import { EXTERNAL_APP_URL, REFERENCE_HTML, SUBJECT, WEB_DIR } from './env';

const listen = (server: Server) =>
  new Promise<number>((ok) => server.listen(0, '127.0.0.1', () => ok((server.address() as AddressInfo).port)));

export default async function globalSetup() {
  const html = readFileSync(REFERENCE_HTML); // never modified
  const ref = createServer((req, res) => {
    const path = (req.url ?? '/').split('?')[0];
    if (path === '/' || path === '/index.html') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
      res.end(html);
    } else {
      res.writeHead(404).end();
    }
  });
  process.env.PARITY_REF_URL = `http://127.0.0.1:${await listen(ref)}/`;
  const closers: (() => Promise<unknown>)[] = [() => new Promise((ok) => ref.close(ok))];

  if (EXTERNAL_APP_URL) {
    process.env.PARITY_APP_URL_RESOLVED = EXTERNAL_APP_URL;
  } else if (SUBJECT === 'ref') {
    process.env.PARITY_APP_URL_RESOLVED = process.env.PARITY_REF_URL;
  } else {
    process.env.VITE_MOCK = '1';
    const { createServer: createVite } = await import('vite');
    const vite = await createVite({
      root: WEB_DIR,
      configFile: false,
      plugins: [(await import('@vitejs/plugin-react')).default()],
      server: { host: '127.0.0.1', port: 0, strictPort: false, fs: { allow: [WEB_DIR + '/../..'] }, hmr: false },
      logLevel: 'warn',
    });
    await vite.listen();
    const addr = vite.httpServer!.address() as AddressInfo;
    process.env.PARITY_APP_URL_RESOLVED = `http://127.0.0.1:${addr.port}/`;
    closers.push(() => vite.close());
  }
  return async () => {
    for (const close of closers) await close();
  };
}
