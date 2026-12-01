/** Owner: research-admin agent. */
import type { ComponentType } from 'react';
import AuditScreen from './Audit';
import BrokersScreen from './Brokers';
import LabScreen from './Lab';
import LiveScreen from './Live';
import PerformanceScreen from './Performance';
import ProvidersScreen from './Providers';
import SettingsScreen from './Settings';
import StrategiesScreen from './Strategies';
import StudioScreen from './Studio';

export const researchAdminScreens: Record<
  'studio' | 'strategies' | 'lab' | 'performance' | 'providers' | 'brokers' | 'settings' | 'audit' | 'live',
  ComponentType
> = {
  studio: StudioScreen,
  strategies: StrategiesScreen,
  lab: LabScreen,
  performance: PerformanceScreen,
  providers: ProvidersScreen,
  brokers: BrokersScreen,
  settings: SettingsScreen,
  audit: AuditScreen,
  live: LiveScreen,
};
