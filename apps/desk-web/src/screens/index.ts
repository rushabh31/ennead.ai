/** One component per route. Frozen. */
import type { ComponentType } from 'react';
import type { RouteKey } from '../routes';
import Desk from './desk';
import Opportunities from './opportunities';
import Orders from './orders';
import Receipts from './receipts';
import Mandates from './mandates';
import Room from './room';
import Studio from './studio';
import Strategies from './strategies';
import Lab from './lab';
import Performance from './performance';
import Providers from './providers';
import Brokers from './brokers';
import Settings from './settings';
import Audit from './audit';
import Guard from './guard';
import Models from './models';
import GoLive from './golive';

export const screens: Record<RouteKey, ComponentType> = {
  desk: Desk,
  opportunities: Opportunities,
  orders: Orders,
  receipts: Receipts,
  mandates: Mandates,
  room: Room,
  studio: Studio,
  strategies: Strategies,
  lab: Lab,
  performance: Performance,
  providers: Providers,
  brokers: Brokers,
  settings: Settings,
  audit: Audit,
  guard: Guard,
  models: Models,
  golive: GoLive,
};
