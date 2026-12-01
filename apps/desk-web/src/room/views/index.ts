/**
 * Slice D's seams for the Agent Room (rulings §4). C imports from here only:
 * - `StoryView`, `CrewView`, `EvidenceView`: the view bodies after the run head when `roomView` is not `live`.
 * - `EvCard`, `EvidenceBehind`: evidence cards; C's Transcript renders `<EvidenceBehind d e cards/>` in a row's detail.
 * - `ThoughtRow`, `ThinkCard`: reasoning rows; C's Live side column renders `<ThinkCard/>` after the call card.
 * - `useRunEvidence(runId, bar?, {enabled, seq, environment})` → `{cards, runSource, loading, error}`, `cardsBySeq`,
 *   `sourceLine(card, runSource)`: the evidence read and helpers. Pass `runSource` to `EvidenceBehind` (else `d.market`).
 */
export { StoryView, type StoryViewProps } from './StoryView';
export { CrewView, setCrewSel, type CrewViewProps } from './CrewView';
export { EvidenceView, type EvidenceViewProps } from './EvidenceView';
export { AgentPanel } from './AgentPanel';
export { EvCard, EvidenceBehind, runSourceOf } from './EvCard';
export { ThoughtRow, ThinkCard, agentName } from './Thought';
export {
  useRunEvidence,
  cardsBySeq,
  cardsFor,
  crewStateAt,
  phaseAt,
  thoughtsAt,
  handoffsAt,
  busyRolesAt,
  evidenceSections,
  type EvidenceState,
  type UseRunEvidenceOptions,
} from './viewData';
export { sourceLine, cardSuffix, provenance, PROVENANCE, type RunSource } from './copy';
export type { EvidenceCard, Thought, Handoff, RunEvidence, Verification } from './types';
