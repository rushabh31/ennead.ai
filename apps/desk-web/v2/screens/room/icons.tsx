/** Small stroke icons for the room's own controls, drawn once in one weight. */
const base = { width: 16, height: 16, viewBox: '0 0 16 16', fill: 'none', stroke: 'currentColor', strokeWidth: 1.5, strokeLinecap: 'round', strokeLinejoin: 'round', 'aria-hidden': true } as const;

export const IconPlay = () => (
  <svg {...base}>
    <path d="M4.5 3v10l8-5z" fill="currentColor" stroke="none" />
  </svg>
);
export const IconPause = () => (
  <svg {...base}>
    <path d="M5 3v10M11 3v10" />
  </svg>
);
export const IconPrev = () => (
  <svg {...base}>
    <path d="M10 3 5 8l5 5" />
  </svg>
);
export const IconNext = () => (
  <svg {...base}>
    <path d="m6 3 5 5-5 5" />
  </svg>
);
