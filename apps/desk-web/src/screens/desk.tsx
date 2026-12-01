/** v8 `desk()`: decisions first. The strip, the queue beside what the crew is watching, then equity and the radar. */
import { useLoad } from '../state/hooks';
import { useStore } from '../state/store';
import { Card, Empty, LinkTo, Notice } from '../ui/primitives';
import { EquityChart } from './desk/EquityChart';
import { OppRows } from './desk/OppRows';
import { Queue } from './desk/DeskQueue';
import { Strip } from './desk/Strip';
import { Watch } from './desk/Watch';

function Panels() {
  const { candidates, errors } = useStore();
  return (
    <div className="panels" style={{ gridTemplateColumns: 'repeat(auto-fit,minmax(min(100%,480px),1fr))' }}>
      <EquityChart />
      <Card title="Opportunity radar" action={<LinkTo label="View all" route="opportunities" style_="ghost" />} sub="Ranked by risk-adjusted score">
        {candidates ? <OppRows list={candidates.items.slice(0, 3)} compact /> : errors.candidates ? <Notice>{errors.candidates}</Notice> : <Empty>Loading…</Empty>}
      </Card>
    </div>
  );
}

export default function DeskScreen() {
  // `orders` feeds the flatten dialog of the unprotected item and the all-clear card's held shares
  useLoad(['summary', 'runs', 'candidates', 'orders']);
  return (
    <>
      <Strip />
      <div className="deskq">
        <Queue />
        <Watch />
      </div>
      <Panels />
    </>
  );
}
