/** Drives the `#announce` live region (reference `announce`). */
let lastAt = 0;

export function announce(message: string): void {
  const el = document.querySelector<HTMLElement>('#announce');
  if (!el) return;
  lastAt = Date.now();
  el.textContent = '';
  setTimeout(() => {
    el.textContent = message;
  }, 30);
}

/** A status change that follows the user's own action must not overwrite what that action just announced. */
export function announceUnlessRecent(message: string, windowMs = 2000): void {
  if (Date.now() - lastAt < windowMs) return;
  announce(message);
}
