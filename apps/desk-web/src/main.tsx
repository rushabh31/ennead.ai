/** App entry. */
import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import App from './App';
import { consumeSetupToken } from './shell/setup';
import { getTheme, initTheme } from './theme/theme';
import './styles/ennead10.css';

declare const __DESK_BUILD__: { sha: string; at: string; mock: boolean };

/** Tell which bundle is being served: a head meta (no visible chrome) and a console line. */
function stampBuild() {
  const build = typeof __DESK_BUILD__ === 'undefined' ? { sha: 'unknown', at: 'unknown', mock: false } : __DESK_BUILD__;
  console.info('[desk] build', build);
  let meta = document.querySelector<HTMLMetaElement>('meta[name="desk-build"]');
  if (!meta) {
    meta = document.createElement('meta');
    meta.name = 'desk-build';
    document.head.appendChild(meta);
  }
  meta.content = `${build.sha}@${build.at}`;
}

stampBuild();

async function start() {
  initTheme();
  if (import.meta.env.VITE_MOCK === '1') {
    const { createMock, installMock } = await import('./mocks');
    // the mock server keeps its world in sessionStorage, so a reload keeps guards, paused entries and run progress;
    // a fresh browser session starts from the saved first-paint theme
    // the mock enforces desk-api's per-tenant rate limit (FIX4-RATE) unless VITE_MOCK_RATE_LIMIT=0, or a test seam set
    // before the app loads (`window.__deskMockOptions = { rateLimit: false }`) turns it off
    type Fail = [Parameters<typeof mock.failNext>[0], number, string, string];
    const seam = (window as unknown as { __deskMockOptions?: { rateLimit?: boolean; fail?: Fail[] } }).__deskMockOptions;
    const rateLimit = seam?.rateLimit ?? import.meta.env.VITE_MOCK_RATE_LIMIT !== '0';
    const mock = createMock({ autoPace: true, persist: 'ennead-mock-world', theme: getTheme(), rateLimit });
    // failures a spec queues before the app's first read (a page load starts a new mock world)
    for (const [operation, status, code, message] of seam?.fail ?? []) mock.failNext(operation, status, code, message);
    installMock(mock);
    // test seam of the mock dev server only: Playwright specs move server-side state the UI cannot (an authority that
    // expires, a lost response); never present in a real build
    (window as unknown as { __deskMock?: typeof mock }).__deskMock = mock;
  }
  await consumeSetupToken();
  createRoot(document.getElementById('root')!).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
}

void start();
