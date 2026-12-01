/** The wire shapes the Room views read: the generated contract types (A-data-contracts §4.4–4.5). */
import type { Schemas } from '../../api/client';

export type EvidenceCard = Schemas['EvidenceCard'];
export type RunEvidence = Schemas['RunEvidence'];
export type Verification = EvidenceCard['verification'];
export type EvSection = EvidenceCard['section'];
/** `RunSnapshot.thoughts[]` */
export type Thought = Schemas['RoomThought'];
/** `RunSnapshot.handoffs[]` */
export type Handoff = Schemas['RoomHandoff'];
