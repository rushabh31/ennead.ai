/** "New research run" from the shell (palette): the live book needs live access first, as in the reference. */
import { openNewRun } from '../components/NewRunDialog';
import { go } from '../routes';
import { getEnv, getLiveArmed } from '../theme/book';
import { closeDialog } from './dialog';
import { toast } from './toast';

export function startNewRun(): void {
  if (getEnv() === 'live' && !getLiveArmed()) {
    closeDialog();
    toast('Live trading is locked. Finish live access setup first.');
    go('golive');
    return;
  }
  openNewRun();
}
