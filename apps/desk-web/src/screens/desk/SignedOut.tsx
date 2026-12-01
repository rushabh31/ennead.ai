/** Any 401: the desk head, unchanged, and how to sign in. */
import { copy } from '../../copy';
import { Notice } from '../../ui/primitives';
import { DeskHead } from './DeskHead';

export const SignedOut = () => (
  <>
    <DeskHead />
    <Notice>{copy.shell.signIn}</Notice>
  </>
);
