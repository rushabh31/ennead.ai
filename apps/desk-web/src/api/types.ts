/**
 * Names for the Ennead shapes (mapping plan §2). The shapes themselves are generated into `schema.d.ts`
 * from the OpenAPI contract; this file only gives them short names and adds the few view types the
 * contract does not define. Money is always a decimal STRING; the app never does arithmetic on it.
 */
import type { Schemas } from './client';

export type Environment = Schemas['Environment'];
export type Decimal = Schemas['Decimal'];

// ---- two books, shell --------------------------------------------------------------------------------------
export type Me = Schemas['Me'];
/** an entry of `Me.accounts`: `enabled` = entries allowed (live entry flag), `readable` = the UI may read it */
export type MeAccount = Schemas['Me']['accounts'][number];
export type Theme = Schemas['Preferences']['theme'];
export type Preferences = Schemas['Preferences'];

// ---- room projection (RunSnapshot) -------------------------------------------------------------------------
export type RunSnapshot = Schemas['RunSnapshot'];
export type CrewMember = Schemas['CrewMember'];
export type CrewState = CrewMember['state'];
export type RoomLane = Schemas['RoomLane'];
export type RoomPhase = Schemas['RoomPhase'];
export type RoomVote = Schemas['RoomVote'];
export type RoomDissent = Schemas['RoomDissent'];
export type TradePlan = Schemas['TradePlan'];
export type PlanLevel = Schemas['PlanLevel'];
export type RunQuote = Schemas['RunQuote'];
export type RunPosition = Schemas['RunPosition'];

/**
 * Room projection fields the generated schema does not carry where the Room reads them (all optional; the Room renders
 * each only when the server sends it): the strategy card's `rationale` and the runner-up `note` on the proposal. The
 * server sends both as `proposal_extras.rationale` / `proposal_extras.runner_up_note` (the proposal is digest-bound).
 * Everything else of the projection (planned phases with bars, dissent `summary`, `plan_by_bar`, level `from_bar`,
 * `position_by_bar`, `trade`, `time_limit_bar`, dissent `topic`, `quote_by_bar`) is in the generated types.
 */
export interface RunnerUp {
  strategy_version: string;
  instrument_id?: string;
  score_bp: string;
  note?: string | null;
}
/** Optional proposal fields of the Room's strategy card: why the strategy was chosen, and the runner-up with its note */
export interface ProposalExtras {
  rationale?: string | null;
  runner_up?: RunnerUp | null;
}
export type PositionAtBar = Schemas['PositionAtBar'];

// ---- Ennead_8 (A-data-contracts §4): plan negotiation, evidence, attention, crew projections ------------------
export type FixtureId = Schemas['FixtureId'];
export type Decision = Schemas['Decision'];
/** `Decision.amendment`: the plan change stored on approval; null when none */
export type DecisionAmendment = NonNullable<Schemas['Decision']['amendment']>;
/** `Decision.effective`: the terms in force (the proposal's unless there is an amendment) */
export type EffectiveTerms = NonNullable<Schemas['Decision']['effective']>;
export type PlanOptions = Schemas['PlanOptions'];
export type PlanPoint = Schemas['PlanPoint'];
export type PlanIssue = Schemas['PlanIssue'];
export type PlanIssueCode = Schemas['PlanIssue']['code'];
export type PlanBounds = Schemas['PlanBounds'];
export type PlanOverride = Schemas['PlanOverride'];
export type ApproveRequest = Schemas['ApproveRequest'];
export type RunEvidence = Schemas['RunEvidence'];
export type EvidenceCard = Schemas['EvidenceCard'];
export type EvidenceVerification = Schemas['EvidenceCard']['verification'];
export type EvidenceSection = Schemas['EvidenceCard']['section'];
export type Attention = Schemas['Attention'];
export type AttentionItem = Schemas['AttentionItem'];
export type AttentionKind = AttentionItem['kind'];
export type Thought = Schemas['RoomThought'];
export type Handoff = Schemas['RoomHandoff'];
export type RiskNow = Schemas['RiskNow'];
/** `RunSnapshot.proposal_extras` as the contract defines it (`chosen`, `runner_up` with its `note`) */
export type ProposalExtrasX = Schemas['ProposalExtras'];
export type TradeEntry = Schemas['TradeEntry'];

/** A snapshot of the Ennead mock/server: the room projection fields are always present. */
export type RoomSnapshot = RunSnapshot &
  Required<Pick<RunSnapshot, 'crew' | 'lanes' | 'phases' | 'votes' | 'dissents' | 'pnl_by_bar' | 'spend_by_bar' | 'quote' | 'market_pnl'>>;

// ---- live access --------------------------------------------------------------------------------------------
export type LiveAccess = Schemas['LiveAccess'];
export type LiveAccessStep = Schemas['LiveAccessStep'];
export type LiveStepKey = Schemas['LiveStepKey'];
export type LiveBrokerInput = Schemas['LiveBrokerInput'];
export type LiveLimitsInput = Schemas['LiveLimitsInput'];
export type LiveAuthorityInput = Schemas['LiveAuthorityInput'];

// ---- safety controls ----------------------------------------------------------------------------------------
export type AccountGuards = Schemas['AccountGuards'];
export type GuardKey = keyof Schemas['AccountGuards'];
/** guards that cannot be switched off in the live book (the server answers 422); paper has no locked guard */
export const LIVE_LOCKED_GUARDS: readonly GuardKey[] = ['stale_data', 'uncovered', 'authority_expiry'];
export type CancelWorkingResult = Schemas['CancelWorkingResult'];

// ---- model routing ------------------------------------------------------------------------------------------
export type ModelCatalogEntry = Schemas['ModelCatalogEntry'];
export type ModelRoutingSummary = Schemas['ModelRoutingSummary'];
export type RoutingPreset = Schemas['RoutingPreset'];
export type RoutingPublishResult = Schemas['RoutingPublishResult'];

// ---- views --------------------------------------------------------------------------------------------------
/** The book switch and what sits behind it (state/book.ts). */
export type BookKey = Environment;

// ---- names used while the screens were written against the first draft of this file ----------------------
export type ExpiryChoice = NonNullable<Schemas['LiveAccessStep']['expiry_choice']>;
export type LiveAuthority = NonNullable<Schemas['LiveAccessStep']['authority']>;
export type LiveStep = Schemas['LiveAccessStep'];
export type LiveStepBroker = LiveStep & { key: 'broker' };
export type LiveStepPaperProof = LiveStep & { key: 'paper_proof' };
export type LiveStepLimits = LiveStep & { key: 'limits' };
export type LiveStepAuthority = LiveStep & { key: 'authority' };
export type LiveStepUnlock = LiveStep & { key: 'unlock' };
/** the five switches of `PUT /v1/accounts/{id}/guards` */
export type GuardSwitches = Schemas['AccountGuards'];
/** `GET /v1/accounts/{id}/guards` */
export type Guards = Schemas['AccountGuards'];
export type FlattenPlanX = Schemas['FlattenPlan'];
export type OrderJournalX = Schemas['OrderJournal'];
export type OrderJournalItemX = Schemas['OrderJournal']['items'][number];
export type RunSnapshotX = Schemas['RunSnapshot'];
export type EquityHistoryX = Schemas['EquityHistory'];
export type AccountSummaryX = Schemas['AccountSummary'];
export type ActivityItemX = Schemas['ActivityItem'];
export type ActivityPageX = Schemas['ActivityPage'];
export type CandidateX = Schemas['Candidate'];
export type OpportunitiesX = Schemas['Opportunities'];
export type PerformanceX = Schemas['Performance'];
export type StrategyVersionX = Schemas['StrategyVersion'];
export type MeX = Schemas['Me'];
export type PreferencesX = Schemas['Preferences'];
export type ModelCatalogItem = Schemas['ModelCatalogEntry'];
export type RoutingSummary = Schemas['ModelRoutingSummary'];
export type PublishResult = Schemas['RoutingPublishResult'];

// ---- real desk (docs/superpowers/specs/2026-12-02-real-desk-design.md 6.1, 7.1) -----------------------------------
export type DeskStatus = Schemas['DeskStatus'];
export type DeskStage = DeskStatus['stage'];
export type DeskLifecycle = NonNullable<DeskStatus['lifecycle']>;
export type DeskLifecycleStep = DeskLifecycle['step'];
export type DeskWatched = DeskStatus['watching'][number];
export type DiscoveryProgress = DeskStatus['discovery'];
export type DiscoveryPhase = DiscoveryProgress['phase'];
export type Discovery = Schemas['Discovery'];
export type DiscoveryPolicy = Schemas['DiscoveryPolicy'];
export type DiscoveryScanSummary = Schemas['DiscoveryScanSummary'];
export type WorkspaceKind = DeskStatus['workspace_kind'];
