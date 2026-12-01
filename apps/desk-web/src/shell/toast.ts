/** Drives the single `#toast` element of the shell (prototype `toast`). Frozen. */
let timer: ReturnType<typeof setTimeout> | undefined;

export function toast(message: string): void {
  const el = document.querySelector<HTMLElement>('#toast');
  if (!el) return;
  el.textContent = message;
  el.hidden = false;
  clearTimeout(timer);
  timer = setTimeout(() => {
    el.hidden = true;
  }, 3600);
}
