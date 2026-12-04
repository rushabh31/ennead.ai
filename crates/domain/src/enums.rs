//! Enumerations. Wire names are exactly those of contracts/schemas/defs.v1.json.
//! Every string enum has `ALL`, `as_str()`, `Display` and `FromStr` (use these for DB columns).
use crate::events::EventType;
use crate::money::usd_whole;
use rust_decimal::Decimal;

/// Declares an enum whose serde, `as_str`, `Display` and `FromStr` share one wire name per variant.
#[macro_export]
macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $wire:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
        pub enum $name { $(#[serde(rename = $wire)] $variant),+ }

        impl $name {
            pub const ALL: [$name; [$($wire),+].len()] = [$($name::$variant),+];
            pub fn as_str(self) -> &'static str { match self { $($name::$variant => $wire),+ } }
        }
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self.as_str()) }
        }
        impl std::str::FromStr for $name {
            type Err = $crate::error::DomainError;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                match s {
                    $($wire => Ok($name::$variant),)+
                    other => Err($crate::error::DomainError::Invalid(
                        format!(concat!("unknown ", stringify!($name), " {:?}"), other))),
                }
            }
        }
    };
}

string_enum!(Environment { Paper => "paper", Live => "live" });

string_enum!(RoleKey {
    Coordinator => "coordinator", NewsAnalyst => "news_analyst", TechnicalAnalyst => "technical_analyst",
    QuantResearcher => "quant_researcher", StrategySelector => "strategy_selector", Challenger => "challenger",
    PortfolioPlanner => "portfolio_planner", PositionMonitor => "position_monitor",
    OutcomeReviewer => "outcome_reviewer",
});

impl RoleKey {
    /// Prototype role index 0..8 (the gateway is -1).
    pub fn index(self) -> i16 {
        self as i16
    }
    pub fn from_index(i: i16) -> Option<Self> {
        usize::try_from(i)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
    }
    pub fn key(self) -> &'static str {
        self.as_str()
    }
    pub fn display_name(self) -> &'static str {
        [
            "Coordinator",
            "News analyst",
            "Technical analyst",
            "Quant researcher",
            "Strategy selector",
            "Challenger",
            "Portfolio planner",
            "Position monitor",
            "Outcome reviewer",
        ][self as usize]
    }
    pub fn duty(self) -> &'static str {
        [
            "Schedules bounded evidence collection",
            "Validates release timing and novelty",
            "Measures price trend and liquidity",
            "Estimates payoff and downside",
            "Ranks eligible strategy versions",
            "Challenges assumptions and stale evidence",
            "Builds a sized proposal",
            "Tracks fills and exit conditions",
            "Reconciles outcomes and costs",
        ][self as usize]
    }
    pub fn allowed_tools(self) -> [&'static str; 2] {
        [
            ["snapshot.read", "run.plan"],
            ["news.read", "source.resolve"],
            ["features.read", "quotes.read"],
            ["scenario.evaluate", "model.read"],
            ["strategy.read", "scores.read"],
            ["evidence.read", "scenario.evaluate"],
            ["risk.preview", "account.read"],
            ["position.read", "exits.read"],
            ["ledger.read", "usage.read"],
        ][self as usize]
    }
    /// Trace event type appended for this role's validated output (internal.v1 appendRoleEvent).
    pub fn event_type(self) -> EventType {
        match self {
            RoleKey::Coordinator => EventType::SnapshotPinned,
            RoleKey::NewsAnalyst => EventType::EvidenceVerified,
            RoleKey::TechnicalAnalyst => EventType::FeaturesChecked,
            RoleKey::QuantResearcher => EventType::PayoffEstimated,
            RoleKey::StrategySelector => EventType::StrategySelected,
            RoleKey::Challenger => EventType::StressTested,
            RoleKey::PortfolioPlanner => EventType::ProposalCreated,
            RoleKey::PositionMonitor => EventType::PositionReviewed,
            RoleKey::OutcomeReviewer => EventType::ReceiptPublished,
        }
    }
}

string_enum!(RunStatus {
    Researching => "Researching", ReviewReady => "Review ready", Accepted => "Accepted",
    PartialFill => "Partial fill", Open => "Open", Exiting => "Exiting", Closed => "Closed",
    Declined => "Declined", Abstained => "Abstained",
});

impl RunStatus {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            RunStatus::Closed | RunStatus::Declined | RunStatus::Abstained
        )
    }
    pub fn is_active_order(self) -> bool {
        matches!(
            self,
            RunStatus::Accepted | RunStatus::PartialFill | RunStatus::Open | RunStatus::Exiting
        )
    }
}

string_enum!(OrderState {
    RiskAccepted => "risk_accepted", Ready => "ready", Submitting => "submitting",
    Acknowledged => "acknowledged", PartiallyFilled => "partially_filled", Filled => "filled",
    Rejected => "rejected", Expired => "expired", Canceled => "canceled",
    CancelPending => "cancel_pending", ReplacePending => "replace_pending",
    SubmissionUnknown => "submission_unknown",
});

string_enum!(TapeKind {
    Observe => "Observe", Decision => "Decision", Order => "Order", Buy => "Buy", Sell => "Sell",
    Gate => "Gate", Review => "Review", Plan => "Plan", Dissent => "Dissent", Asked => "Asked",
    Answered => "Answered",
});

string_enum!(Authority { Review => "review", AutoPaper => "auto_paper", ResearchOnly => "research_only" });

impl Authority {
    pub fn ui_label(self) -> &'static str {
        match self {
            Authority::Review => "Review every proposal",
            Authority::AutoPaper => "Automatic paper execution",
            Authority::ResearchOnly => "Research only",
        }
    }
}

string_enum!(RunVariant { Baseline => "baseline", NewsAnalyst => "news_analyst", FullTeam => "full_team" });

string_enum!(FixtureId {
    EarningsSession => "earnings-session", WideSpreadSession => "wide-spread-session",
    EarningsSessionT2 => "earnings-session-t2",
});

impl FixtureId {
    pub fn dataset_label(self) -> &'static str {
        match self {
            FixtureId::EarningsSession => "Earnings session",
            FixtureId::WideSpreadSession => "Wide-spread session",
            // Same bars as the earnings session; the new-run dialog still shows "Earnings
            // session" and picks this fixture from `Mandate.runnable_fixtures`.
            FixtureId::EarningsSessionT2 => "Earnings session · Target 2",
        }
    }
}

string_enum!(PaceMode { Stream => "stream", Instant => "instant", Seed => "seed" });

string_enum!(GateCode {
    MandatePaused => "MANDATE_PAUSED", ResearchOnly => "RESEARCH_ONLY",
    StrategyNotApproved => "STRATEGY_NOT_APPROVED", InsufficientCapital => "INSUFFICIENT_CAPITAL",
    LossLimit => "LOSS_LIMIT", ModelBudget => "MODEL_BUDGET", OutstandingOrder => "OUTSTANDING_ORDER",
    SpreadLimit => "SPREAD_LIMIT", AccountPaused => "ACCOUNT_PAUSED", LiveDisabled => "LIVE_DISABLED",
    AuthorityExpired => "AUTHORITY_EXPIRED", TradingWindow => "TRADING_WINDOW",
    QuoteStale => "QUOTE_STALE", OrderTypeNotAllowed => "ORDER_TYPE_NOT_ALLOWED",
    DailyLossLatched => "DAILY_LOSS_LATCHED", DrawdownLimit => "DRAWDOWN_LIMIT",
    LossCooldown => "LOSS_COOLDOWN", MaxActivePositions => "MAX_ACTIVE_POSITIONS",
    MaxOrdersPerDay => "MAX_ORDERS_PER_DAY", ExposureLimit => "EXPOSURE_LIMIT",
    OvernightExposure => "OVERNIGHT_EXPOSURE", SlippageLimit => "SLIPPAGE_LIMIT",
    ParticipationLimit => "PARTICIPATION_LIMIT", ExplorationNotPaper => "EXPLORATION_NOT_PAPER",
    OvernightNotPaper => "OVERNIGHT_NOT_PAPER", CorporateAction => "CORPORATE_ACTION",
});

impl GateCode {
    /// Exact prototype messages (numeric.json#gates.messages). `reservation` is used by
    /// `InsufficientCapital`; `max_spread_bp` (default 15) by `SpreadLimit`.
    pub fn message(self, reservation: Option<Decimal>, max_spread_bp: Option<Decimal>) -> String {
        match self {
            GateCode::MandatePaused => "Mandate is paused.".into(),
            GateCode::ResearchOnly => "Research-only mandate.".into(),
            GateCode::StrategyNotApproved => "Strategy outside the approved mandate.".into(),
            GateCode::InsufficientCapital => format!(
                "Insufficient capital to reserve {}.",
                usd_whole(reservation.unwrap_or_default())
            ),
            GateCode::LossLimit => "Proposed exposure exceeds a loss limit.".into(),
            GateCode::ModelBudget => "Fixture cost exceeds mandate model budget.".into(),
            GateCode::OutstandingOrder => "This mandate has an outstanding order.".into(),
            GateCode::SpreadLimit => format!(
                "Spread exceeds the {} bp ceiling.",
                max_spread_bp
                    .unwrap_or_else(|| Decimal::from(15))
                    .normalize()
            ),
            GateCode::AccountPaused => "Account is paused. New exposure is blocked.".into(),
            GateCode::LiveDisabled => {
                "Live trading is turned off by the operator. Nothing can be sent to a live broker."
                    .into()
            }
            GateCode::AuthorityExpired => "Mandate authority has expired.".into(),
            GateCode::TradingWindow => "Outside the mandate trading window.".into(),
            GateCode::QuoteStale => "Quote is older than the mandate allows.".into(),
            GateCode::OrderTypeNotAllowed => "Order type is not allowed by the mandate.".into(),
            GateCode::DailyLossLatched => {
                "Daily loss limit reached. New entries are blocked until reset.".into()
            }
            GateCode::DrawdownLimit => "Drawdown limit reached. New entries are blocked.".into(),
            GateCode::LossCooldown => "Cooling down after consecutive losses.".into(),
            GateCode::MaxActivePositions => "Maximum active positions reached.".into(),
            GateCode::MaxOrdersPerDay => "Daily order limit reached.".into(),
            GateCode::ExposureLimit => "Proposed exposure exceeds a portfolio limit.".into(),
            GateCode::OvernightExposure => "Position would be held overnight.".into(),
            GateCode::SlippageLimit => "Expected slippage exceeds the mandate limit.".into(),
            GateCode::ParticipationLimit => "Order size exceeds the participation limit.".into(),
            GateCode::ExplorationNotPaper => {
                "Exploration runs only on a paper account, within its limits.".into()
            }
            // Overnight-paper design 10: an overnight version is never live.
            GateCode::OvernightNotPaper => "Overnight holds run only on a paper account.".into(),
            // Overnight-paper design 8 (ON-1): never hold through an ex-date; an unread source fails closed.
            GateCode::CorporateAction => "A corporate action falls inside the planned hold.".into(),
        }
    }
}

string_enum!(RejectionCode {
    SpreadLimit => "SPREAD_LIMIT", ScoreNotPositive => "SCORE_NOT_POSITIVE",
    LowerBoundNotPositive => "LOWER_BOUND_NOT_POSITIVE", NoModelSupport => "NO_MODEL_SUPPORT",
    NoExecutableQuote => "NO_EXECUTABLE_QUOTE", Capacity => "CAPACITY", StressLimit => "STRESS_LIMIT",
    Warmup => "WARMUP", NotInUniverse => "NOT_IN_UNIVERSE",
});

// Overnight-paper design 8: the corporate actions that block an overnight hold through their
// ex-date (desk.corporate_action.kind, migration 0039).
string_enum!(CorporateActionKind {
    Split => "split", ReverseSplit => "reverse_split", SpinOff => "spin_off", Merger => "merger",
    CashDividend => "cash_dividend",
});

string_enum!(GatewayKind {
    Simulator => "simulator", AlpacaPaper => "alpaca_paper", RobinhoodMcp => "robinhood_mcp",
    AlpacaLive => "alpaca_live",
});

// Rust-design rebuild W0 (plan 2026-12-04): operator position commands (0046, paper only), the
// episode's controller and the missed-opportunity codes (0045). Wire names as in defs.v1.json.
string_enum!(OperatorAction {
    TakeProfitQty => "TakeProfitQty", TakeProfitPercent => "TakeProfitPercent", CloseAll => "CloseAll",
    TakeControl => "TakeControl", ResumeAuto => "ResumeAuto",
});

string_enum!(CommandStatus {
    Accepted => "Accepted", Working => "Working", PartFilled => "PartFilled", Completed => "Completed",
    Expired => "Expired", AlreadyFlat => "AlreadyFlat", Rejected => "Rejected", Reconciling => "Reconciling",
});

string_enum!(Controller { Agent => "agent", Human => "human" });

string_enum!(MissedCode {
    SkippedPrice => "SKIPPED_PRICE", StaleData => "STALE_DATA", BidAtStop => "BID_AT_STOP",
    EntryExpired => "ENTRY_EXPIRED",
});
