import type { CSSProperties } from 'react';
import { EnneadIcon } from './logo';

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

export function Brand({ name }: { name: string }) {
  return (
    <span className="flex items-center gap-2.5">
      <EnneadIcon size={26} />
      <b className="text-[16px] font-bold tracking-[-0.02em]">{name}</b>
      <span className="rounded-md border border-fd-primary/40 bg-fd-primary/10 px-1.5 py-px text-[10px] font-semibold tracking-[0.12em] text-fd-primary">
        AI AGENTS
      </span>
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
