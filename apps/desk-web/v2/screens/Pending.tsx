/** Shown until a screen's agent replaces it. */
import { names, route } from '../../src/routes';
import { Empty, PageHead, Panel } from '../design/primitives';

export function Pending() {
  return (
    <>
      <PageHead title={names[route()]} />
      <Panel>
        <Empty>This screen is being rebuilt.</Empty>
      </Panel>
    </>
  );
}
