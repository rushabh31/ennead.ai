import { useId } from 'react';

// The Ennead app icon (from the 2026-12 banner): nine agent dots on an indigo tile, the coordinator lit.
const dots = [
  ['#c4c7d6', '#71b0ea', '#57bec6'],
  ['#818cea', '#ffffff', '#eaae46'],
  ['#e38d74', '#57bf9b', '#a7c165'],
];

export function EnneadIcon({ size = 28, className }: { size?: number; className?: string }) {
  const id = useId().replace(/:/g, '');
  return (
    <svg width={size} height={size} viewBox="0 0 64 64" className={className} aria-hidden="true">
      <defs>
        <linearGradient id={`${id}t`} x1="0" y1="0" x2="0" y2="1">
          <stop offset="0" stopColor="#2a2366" />
          <stop offset="1" stopColor="#1b163e" />
        </linearGradient>
        <radialGradient id={`${id}g`}>
          <stop offset="0" stopColor="#fff" stopOpacity="0.9" />
          <stop offset="1" stopColor="#fff" stopOpacity="0" />
        </radialGradient>
      </defs>
      <rect x="1" y="1" width="62" height="62" rx="16" fill={`url(#${id}t)`} stroke="#9b87f5" strokeOpacity="0.35" />
      <circle cx="32" cy="32" r="13" fill={`url(#${id}g)`} />
      {dots.map((row, r) =>
        row.map((c, k) => (
          <circle key={`${r}${k}`} cx={20 + k * 12} cy={20 + r * 12} r={r === 1 && k === 1 ? 6.2 : 4.4} fill={c} />
        )),
      )}
    </svg>
  );
}
