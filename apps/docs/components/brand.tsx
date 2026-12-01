import type { CSSProperties } from 'react';

// Agent colours from DESIGN.md, in crew order.
export const agentColors = {
  coordinator: '#D7DCE5',
  news: '#7CC4FF',
  technical: '#5FD4D6',
  quant: '#8E9BFF',
  selector: '#F28DC8',
  challenger: '#F5B544',
  planner: '#FF9C7A',
  monitor: '#5FD6A5',
  reviewer: '#B8D96A',
} as const;

export type AgentName = keyof typeof agentColors;

export function EnneadMark() {
  return (
    <span className="ennead-mark" aria-hidden="true">
      {Object.values(agentColors).map((c) => (
        <i key={c} style={{ '--c': c } as CSSProperties} />
      ))}
    </span>
  );
}

export function Brand({ name }: { name: string }) {
  return (
    <span className="flex items-center gap-2.5">
      <EnneadMark />
      <b className="text-[16px] font-bold tracking-[-0.02em]">{name}</b>
    </span>
  );
}

/** Inline agent colour chip for MDX: <Agent name="quant">Quant</Agent> */
export function Agent({ name, children }: { name: AgentName; children?: React.ReactNode }) {
  return (
    <span className="whitespace-nowrap">
      <span className="agent-dot" style={{ '--c': agentColors[name] ?? '#8FA3B8' } as CSSProperties} />
      {children ?? name}
    </span>
  );
}
