/** Owner: workspace agent. Exports desk, opportunities, orders, receipts, mandates. */
import type { ComponentType } from 'react';
import { Desk } from './Desk';
import { Mandates } from './Mandates';
import { Opportunities } from './Opportunities';
import { Orders } from './Orders';
import { Receipts } from './Receipts';

export { ReceiptDialog } from './ReceiptDialog';

export const workspaceScreens: Record<'desk' | 'opportunities' | 'orders' | 'receipts' | 'mandates', ComponentType> = {
  desk: Desk,
  opportunities: Opportunities,
  orders: Orders,
  receipts: Receipts,
  mandates: Mandates,
};
