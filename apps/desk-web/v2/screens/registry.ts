/** Route key -> screen. FROZEN (lead-owned). Each group's index.ts is owned by one agent. */
import type { ComponentType } from 'react';
import type { RouteKey } from '../../src/routes';
import { researchAdminScreens } from './research-admin';
import { roomScreens } from './room';
import { workspaceScreens } from './workspace';

export type ScreenKey = RouteKey | 'live';

const all: Partial<Record<ScreenKey, ComponentType>> = {
  ...workspaceScreens,
  ...roomScreens,
  ...researchAdminScreens,
};

export function screenFor(key: ScreenKey): ComponentType {
  return all[key] ?? all.desk ?? Placeholder;
}

function Placeholder() {
  return null;
}
