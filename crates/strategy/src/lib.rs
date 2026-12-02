//! Owner: task A. Manifests, two-stage screen, ranking and the baseline proposal builder.
pub mod baseline;
pub mod error;
pub mod manifest;
pub mod market_run;
pub mod rank;
pub mod screen;
pub mod signals;

pub use baseline::{build_proposal, sizing_input_for, BaselineContext};
pub use error::StrategyError;
pub use manifest::{
    approved_for, check_chandelier, check_final_target, check_relative_final_target,
    load_manifests, load_manifests_for, EvidencePolicy, FinalTargetError, RelativeChandelier,
    RelativeExitPolicy, RelativeFinalTarget, StrategyManifest, StrategyManifestLite,
    FINAL_TARGET_NEEDS_REMAINDER, MARKET_SUBDIR,
};
pub use market_run::{
    market_run_eligibility_for, market_signal, MarketAbstain, MarketSignalAbstain,
};
pub use rank::{
    candidate_why, rank, score_pair, why_for, CandidateState, PairInput, PairScore, Ranking,
};
pub use screen::{screen, ScreenPolicy, ScreenRow};
