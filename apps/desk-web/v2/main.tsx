/** Entry for the Departures redesign (served at /v2.html). Mirrors src/main.tsx. */
import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { consumeSetupToken } from '../src/shell/setup';
import { StoreProvider } from '../src/state/store';
import './design/tokens.css';
import { Shell } from './shell/Shell';

async function start() {
  if (import.meta.env.VITE_MOCK === '1') {
    const { createMock, installMock } = await import('../src/mocks');
    const mock = createMock({ autoPace: true });
    const { applyMockProposal } = await import('./mocks/proposal');
    applyMockProposal(mock);
    installMock(mock);
  }
  await consumeSetupToken();
  createRoot(document.getElementById('root')!).render(
    <StrictMode>
      <StoreProvider>
        <Shell />
      </StoreProvider>
    </StrictMode>,
  );
}

void start();
