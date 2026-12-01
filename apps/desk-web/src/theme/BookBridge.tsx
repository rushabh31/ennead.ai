/**
 * Keeps the Paper / Live switch (src/theme/book) and the data layer (src/state/book) in step.
 * Mount once inside `StoreProvider`. Renders nothing.
 */
import { useEffect } from 'react';
import { useBookData } from '../state/book';
import { restoreBook, setLiveArmed, useBook } from './book';

export function BookBridge(): null {
  const { env } = useBook();
  const data = useBookData();
  const { env: dataEnv, setEnv: setDataEnv, liveReady } = data;

  // The switch drives the store's book.
  useEffect(() => {
    if (env !== dataEnv) setDataEnv(env);
  }, [env, dataEnv, setDataEnv]);

  // The server's verdict drives the lock.
  useEffect(() => {
    setLiveArmed(liveReady);
  }, [liveReady]);

  // Leaving the app's store resets the switch so a later mount starts from what the tab remembers.
  useEffect(() => restoreBook, []);

  return null;
}
