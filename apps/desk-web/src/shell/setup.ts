/** Owner: F1. The one-use link printed by `deskctl init`: `/setup?token=...`. */
import { api } from '../api/client';
import { toast } from './toast';

export async function consumeSetupToken(): Promise<void> {
  const token = new URLSearchParams(location.search).get('token');
  if (location.pathname !== '/setup' || !token) return;
  // the token leaves the address bar and history before anything else happens
  history.replaceState(null, '', '/' + location.hash);
  try {
    await api.completeSetup({}, { token });
  } catch (error) {
    toast((error as Error).message);
  }
}
