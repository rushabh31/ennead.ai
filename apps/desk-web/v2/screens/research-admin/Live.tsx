/** Live workspace preview. Live trading is disabled: this screen offers no live action. */
import { copy } from '../../../src/copy';
import { useStore } from '../../../src/state/store';
import { Button, LinkButton, Notice, PageHead, Panel, Pill } from '../../design/primitives';

const t = copy.live;

export default function LiveScreen() {
  const { setMode } = useStore();
  const back = () => {
    setMode('paper');
    location.hash = 'desk';
  };
  return (
    <div className="ra-page">
      <PageHead title={t.title} lede={t.sub} actions={<Pill tone="plan">Live trading disabled</Pill>} />
      <Notice tone="plan">
        <span>
          <b>Live trading is disabled.</b> {t.notice}
        </span>
      </Notice>
      <div className="ra-cols" style={{ gridTemplateColumns: 'repeat(auto-fit, minmax(280px, 1fr))' }}>
        <Panel title={t.connect}>
          <div className="ra-form">
            <p>{t.connectText}</p>
            <div>
              <LinkButton href="#brokers">{t.brokers}</LinkButton>
            </div>
          </div>
        </Panel>
        <Panel title={t.back}>
          <div className="ra-form">
            <p>{t.backText}</p>
            <div>
              <Button kind="primary" onClick={back}>
                {t.open}
              </Button>
            </div>
          </div>
        </Panel>
      </div>
    </div>
  );
}
