import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { OrdersTable } from './Orders';
import { ReceiptBody } from './ReceiptDialog';
import { ReceiptsView } from './Receipts';

const noop = () => undefined;

describe('workspace views', () => {
  it('renders a trade receipt with signed money and fills', () => {
    const receipt = {
      receipt_kind: 'trade', display_id: 'R-1', status: 'final', simulation_label: 'Paper receipt', net_contribution: '-4.20',
      entry_basis: '2003.00', exit_proceeds: '1990.00', gross_realized: '-13.00', broker_fees: '1.00', broker_cash_change: '-14.00',
      llm_total: '0.84', other_allocated: '0.00', fills: [{ execution_id: 'e1', side: 'buy', quantity: 40, price: '50.05' }],
    } as never;
    render(<ReceiptBody receipt={receipt} runId="r" onExport={noop} onTrace={noop} />);
    expect(screen.getAllByText(/▼/).length).toBeGreaterThan(0);
    expect(screen.getByText('Buy')).toBeTruthy();
    expect(screen.getByText('Export JSON')).toBeTruthy();
  });
  it('shows loading, error and empty states', () => {
    const { rerender } = render(<ReceiptsView rows={undefined} onOpen={noop} />);
    expect(screen.getByLabelText('Loading')).toBeTruthy();
    rerender(<ReceiptsView rows={undefined} error="boom" onOpen={noop} />);
    expect(screen.getByRole('alert').textContent).toBe('boom');
    rerender(<ReceiptsView rows={[]} onOpen={noop} />);
    expect(screen.getByText(/A receipt appears/)).toBeTruthy();
  });
  it('renders the order journal and its empty state', () => {
    const item = { run_id: 'a', display_id: 'R-2', instrument: 'KITE', status: 'Open', shares_held: 40, orders: [], protection: {}, reservation: {} };
    const { rerender } = render(<OrdersTable journal={{ items: [item] } as never} />);
    expect(screen.getByText('R-2')).toBeTruthy();
    rerender(<OrdersTable journal={{ items: [] } as never} />);
    expect(screen.getByText(/No paper orders yet/)).toBeTruthy();
  });
});
