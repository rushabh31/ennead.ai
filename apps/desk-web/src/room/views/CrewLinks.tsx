/** The Crew connectors and disagreement chips (reference `drawCrewLinks` output), as JSX from routed geometry. */
import { Fragment } from 'react';
import type { CrewGeometry } from './crewRoute';

const MARKERS = ['n', 'new', 't'] as const;

export function CrewLinks({ geo }: { geo: CrewGeometry }) {
  return (
    <>
      <svg className="clinks" aria-hidden="true" viewBox={'0 0 ' + geo.W + ' ' + geo.H} width={geo.W} height={geo.H}>
        <defs>
          {MARKERS.map((k) => (
            <marker
              key={k}
              id={'cm-' + k}
              viewBox="0 0 10 10"
              refX="9"
              refY="5"
              markerWidth="9"
              markerHeight="9"
              markerUnits="userSpaceOnUse"
              orient="auto"
            >
              <path d="M1 1.5L9 5L1 8.5z" className={'cmk-' + k} />
            </marker>
          ))}
        </defs>
        {geo.paths.map((p, i) => (
          <Fragment key={i}>
            <path d={p.d} className={p.cls} markerEnd={'url(#cm-' + p.marker + ')'} />
            {p.dot ? (
              <circle r="3.5" className="cdot">
                <animateMotion dur="1.8s" repeatCount="indefinite" path={p.d} />
              </circle>
            ) : null}
          </Fragment>
        ))}
      </svg>
      <div id="cchips" aria-hidden="true">
        {geo.chips.map((c, i) => (
          <span key={i} className="cchip t" title="Disagreement" style={{ left: c.x + 'px', top: c.y + 'px' }}>
            ≠
          </span>
        ))}
      </div>
    </>
  );
}
