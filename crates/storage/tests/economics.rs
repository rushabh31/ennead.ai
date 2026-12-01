//! Task G: ledger, usage, settlement, receipts and summary against real databases. Books are
//! written through the `desk_api` role so row-level security applies.
use chrono::{DateTime, TimeZone, Utc};
use domain::enums::{Environment, RoleKey};
use domain::error::ErrorCode;
use domain::ids::{AttemptId, RunId, TradeId};
use domain::money::parse_decimal;
use domain::time::bar_time;
use execution::Side;
use ledger::{ExecutionFact, JournalEntry, JournalKind};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::path::PathBuf;
use storage::ledger::{self as books, PostOutcome};
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::usage::{self, AttemptSettle, AttemptStart, Finality, ReserveRequest};
use storage::{receipts, settlement, summary, tx, StorageError};
use uuid::Uuid;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn load(rel: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(root().join(rel)).unwrap()).unwrap()
}

fn start() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 20, 15, 0, 0).unwrap()
}

struct Desk {
    owner: PgPool,
    api: PgPool,
    t: SeededTenant,
}

struct Run {
    id: RunId,
    decision: Uuid,
}

impl Desk {
    async fn new(owner: PgPool) -> Self {
        let t = seeded(&owner).await;
        let api = role_pool(&owner, "desk_api").await;
        Self { owner, api, t }
    }

    async fn tx(&self) -> tx::Tx<'static> {
        tx::scoped(&self.api, self.t.ids.tenant).await.unwrap()
    }

    async fn exec(&self, sql: &str) {
        sqlx::query(sql).execute(&self.owner).await.unwrap();
    }

    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }

    async fn decimal(&self, sql: &str) -> Decimal {
        sqlx::query_scalar(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }

    /// A run at `bar` with an approved (or `decision_status`) proposal.
    async fn run(
        &self,
        number: u32,
        variant: &str,
        status: &str,
        bar: i32,
        decision_status: &str,
    ) -> Run {
        let id = RunId::from_uuid(
            format!("00000000-0000-4000-8000-{number:012}")
                .parse()
                .unwrap(),
        );
        let ids = &self.t.ids;
        sqlx::query(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
               idempotency_key, request_hash, created_at)
             VALUES ($1,$2,$3,$4,'paper',$5,1,$6,'earnings-session','manual',$7,$8,$9,'h',$10)",
        )
        .bind(ids.tenant.as_uuid())
        .bind(id.as_uuid())
        .bind(format!("R-{number}"))
        .bind(ids.paper_account.as_uuid())
        .bind(ids.mandate.as_uuid())
        .bind(variant)
        .bind(status)
        .bind(
            json!([{"role": "coordinator", "profile_id": "paper.coordinator", "revision": 1,
                      "provider_type": "openai", "model": "fixture-model"}]),
        )
        .bind(id.to_string())
        .bind(bar_time(start(), 10))
        .execute(&self.owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar, pace_mode)
             VALUES ($1,$2,'simulated',$3,$4,'instant')",
        )
        .bind(ids.tenant.as_uuid())
        .bind(id.as_uuid())
        .bind(start())
        .bind(bar)
        .execute(&self.owner)
        .await
        .unwrap();
        let decision = Uuid::new_v4();
        let proposal = json!({
            "instrument_id": "SYN:KITE", "symbol": "KITE", "side": "buy", "order_type": "limit",
            "quantity": 40, "limit_price": "50.05", "stop_trigger": "49.50", "fee_reserve": "1.00",
            "cash_reservation": "2003.00", "strategy_version": "event-continuation@3",
            "score_bp": "18.00", "runner_up": null, "decided_at": "2026-11-20T15:10:00Z",
        });
        sqlx::query(
            "INSERT INTO desk.decision (tenant_id, decision_id, run_id, account_id, environment,
               mandate_id, mandate_revision, proposal, proposal_digest, authority, status,
               expires_at, created_at)
             VALUES ($1,$2,$3,$4,'paper',$5,1,$6,$7,'approval_required',$8,$9,$9)",
        )
        .bind(ids.tenant.as_uuid())
        .bind(decision)
        .bind(id.as_uuid())
        .bind(ids.paper_account.as_uuid())
        .bind(ids.mandate.as_uuid())
        .bind(proposal)
        .bind(format!("sha256:{number:064}"))
        .bind(decision_status)
        .bind(bar_time(start(), 11))
        .execute(&self.owner)
        .await
        .unwrap();
        Run { id, decision }
    }

    fn fact(
        &self,
        run: &Run,
        id: &str,
        side: Side,
        qty: i64,
        price: Decimal,
        bar: u32,
    ) -> ExecutionFact {
        ExecutionFact {
            execution_id: id.into(),
            instrument_id: "SYN:KITE".into(),
            side,
            qty,
            price,
            fee: dec!(0.10),
            at: bar_time(start(), bar),
            mandate_id: self.t.ids.mandate,
            run_id: Some(run.id),
        }
    }

    fn fixture_facts(&self, run: &Run) -> Vec<ExecutionFact> {
        vec![
            self.fact(run, "E1", Side::Buy, 16, dec!(50.00), 12),
            self.fact(run, "E2", Side::Buy, 24, dec!(50.05), 13),
            self.fact(run, "X1", Side::Sell, 25, dec!(50.80), 20),
            self.fact(run, "X2", Side::Sell, 15, dec!(50.60), 23),
        ]
    }

    async fn post(&self, fact: &ExecutionFact) -> PostOutcome {
        let mut t = self.tx().await;
        let out = books::post_execution(
            &mut t,
            self.t.ids.tenant,
            self.t.ids.paper_account,
            Environment::Paper,
            fact,
        )
        .await
        .unwrap();
        t.commit().await.unwrap();
        out
    }

    /// What B1's booking leaves behind for the fixture trade, ledger posted through G.
    async fn book_fixture_trade(&self, run: &Run) {
        let ids = &self.t.ids;
        let (entry, exit) = (Uuid::new_v4(), Uuid::new_v4());
        for (intent, kind, side, order_type, limit) in [
            (entry, "entry", "buy", "limit", Some(dec!(50.05))),
            (exit, "exit", "sell", "market", None),
        ] {
            sqlx::query(
                "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
                   client_order_id, kind, side, order_type, mandate_id, run_id, decision_digest,
                   strategy_digest, instrument_id, quantity, limit_usd, fee_cap_usd, expires_at,
                   state, filled_qty, leaves_qty, gateway)
                 VALUES ($1,$2,'paper',$3,$4,$5,$6,$7,$8,$9,'d','s','SYN:KITE',40,$10,1,now(),
                   'filled',40,0,'simulator')",
            )
            .bind(ids.tenant.as_uuid())
            .bind(ids.paper_account.as_uuid())
            .bind(intent)
            .bind(intent.to_string())
            .bind(kind)
            .bind(side)
            .bind(order_type)
            .bind(ids.mandate.as_uuid())
            .bind(run.id.as_uuid())
            .bind(limit)
            .execute(&self.owner)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO desk.risk_reservation (tenant_id, account_id, environment, intent_id,
               mandate_id, reserved_usd, remaining_usd, state)
             VALUES ($1,$2,'paper',$3,$4,2003,0,'released')",
        )
        .bind(ids.tenant.as_uuid())
        .bind(ids.paper_account.as_uuid())
        .bind(entry)
        .bind(ids.mandate.as_uuid())
        .execute(&self.owner)
        .await
        .unwrap();
        for f in self.fixture_facts(run) {
            let buy = f.side == Side::Buy;
            sqlx::query(
                "INSERT INTO desk.execution (tenant_id, account_id, environment,
                   broker_execution_id, intent_id, side, instrument_id, quantity, price_usd,
                   fee_usd, venue_time, source, payload_digest)
                 VALUES ($1,$2,'paper',$3,$4,$5,$6,$7,$8,$9,$10,'simulation','p')",
            )
            .bind(ids.tenant.as_uuid())
            .bind(ids.paper_account.as_uuid())
            .bind(&f.execution_id)
            .bind(if buy { entry } else { exit })
            .bind(if buy { "buy" } else { "sell" })
            .bind(&f.instrument_id)
            .bind(f.qty)
            .bind(f.price)
            .bind(f.fee)
            .bind(f.at)
            .execute(&self.owner)
            .await
            .unwrap();
            self.post(&f).await;
        }
        self.exec("UPDATE desk.account SET available_usd = 25912 WHERE environment = 'paper'")
            .await;
        self.exec("UPDATE desk.mandate_allocation SET available_usd = 2077.40")
            .await;
        sqlx::query(
            "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
               mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
               desired_protective_qty, confirmed_protective_qty, state, opened_at, closed_at)
             VALUES ($1,$2,$3,'paper',$4,$5,'SYN:KITE','event-continuation@3','{}',0,0,0,'closed',
               $6,$7)",
        )
        .bind(ids.tenant.as_uuid())
        .bind(Uuid::new_v4())
        .bind(ids.paper_account.as_uuid())
        .bind(ids.mandate.as_uuid())
        .bind(run.id.as_uuid())
        .bind(bar_time(start(), 12))
        .bind(bar_time(start(), 23))
        .execute(&self.owner)
        .await
        .unwrap();
    }

    fn reservation(&self, run: &Run, role: RoleKey, max: Decimal) -> ReserveRequest {
        ReserveRequest {
            run_id: run.id,
            role,
            logical_invocation: format!("{role}:1"),
            max_cost: max,
        }
    }

    async fn start(&self, run: &Run, role: RoleKey, max: Decimal, attempt_no: i32) -> AttemptId {
        let r = usage::reserve(
            &self.api,
            self.t.ids.tenant,
            self.reservation(run, role, max),
        )
        .await
        .unwrap();
        usage::start_attempt(
            &self.api,
            self.t.ids.tenant,
            AttemptStart {
                reservation_id: r.reservation_id,
                run_id: run.id,
                role,
                logical_invocation: format!("{role}:1"),
                attempt_no,
                provider_type: "openai".into(),
                route: "primary".into(),
                requested_model: "fixture-model".into(),
                profile_id: format!("paper.{role}"),
                profile_revision: 1,
                prompt_digest: "sha256:p".into(),
                context_digest: "sha256:c".into(),
                included_source_ids: vec!["E-14@1".into()],
                excluded_source_ids: vec![],
                requested_at: bar_time(start(), 2),
                is_fixture: true,
            },
        )
        .await
        .unwrap()
    }

    async fn settle(
        &self,
        attempt: AttemptId,
        s: AttemptSettle,
    ) -> Result<usage::SettleDto, StorageError> {
        usage::settle_attempt(&self.api, self.t.ids.tenant, attempt, s).await
    }

    /// The nine fixture role calls, all final.
    async fn spend_fixture_roles(&self, run: &Run) {
        let session = load("fixtures/earnings-session/session.json");
        for (role, spec) in RoleKey::ALL
            .into_iter()
            .zip(session["roles"].as_array().unwrap())
        {
            let cost = parse_decimal(spec["cost"].as_str().unwrap()).unwrap();
            let attempt = self.start(run, role, cost, 1).await;
            let mut s = reported(cost);
            s.normalized = Some(usage::NormalizedUsageDto {
                uncached_input: spec["input_tokens"].as_i64().unwrap(),
                output: spec["output_tokens"].as_i64().unwrap(),
                ..Default::default()
            });
            self.settle(attempt, s).await.unwrap();
        }
    }

    async fn settle_receipt(&self, run: &Run) -> Option<i32> {
        let mut t = self.tx().await;
        let out = settlement::settle_receipt(&mut t, self.t.ids.tenant, run.id)
            .await
            .unwrap();
        t.commit().await.unwrap();
        out
    }

    async fn latest(&self, run: &Run) -> Value {
        let mut t = self.tx().await;
        receipts::latest(&mut t, run.id).await.unwrap().unwrap()
    }

    async fn review(&self, run: &Run, ticket: Option<&str>) -> (i32, String) {
        let mut t = self.tx().await;
        let out = settlement::submit_review(&mut t, self.t.ids.tenant, run.id, ticket)
            .await
            .unwrap();
        t.commit().await.unwrap();
        out
    }

    async fn summary(&self) -> Value {
        let mut t = self.tx().await;
        let s = summary::account_summary(&mut t, self.t.ids.paper_account)
            .await
            .unwrap();
        t.commit().await.unwrap();
        serde_json::to_value(s).unwrap()
    }

    async fn performance(&self) -> Value {
        let mut t = self.tx().await;
        let p = summary::performance(&mut t, self.t.ids.paper_account)
            .await
            .unwrap();
        serde_json::to_value(p).unwrap()
    }

    /// (settled, reserved) of the run budget.
    async fn budget(&self, scope: &str) -> (Decimal, Decimal) {
        sqlx::query_as("SELECT settled_usd, reserved_usd FROM desk.usage_budget WHERE scope = $1")
            .bind(scope)
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }
}

fn settle_as(finality: Finality) -> AttemptSettle {
    AttemptSettle {
        finality,
        provider_request_id: None,
        resolved_model: None,
        raw_usage: None,
        normalized: None,
        tool_charges: None,
        estimated_cost: None,
        reported_cost: None,
        price_table_version: None,
        pricing_sku: None,
        observed_latency_ms: None,
    }
}

fn reported(cost: Decimal) -> AttemptSettle {
    AttemptSettle {
        reported_cost: Some(cost),
        raw_usage: Some(json!({"input_tokens": 1})),
        ..settle_as(Finality::Final)
    }
}

fn error_code(e: StorageError) -> ErrorCode {
    domain::error::ApiError::from(e).code
}

// ---- ledger -----------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn ledger_cash_on_a_fresh_account_opens_it_once(pool: PgPool) {
    let desk = Desk::new(pool).await;
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.journal_transaction")
            .await,
        0
    );
    for _ in 0..2 {
        let mut t = desk.tx().await;
        let cash = books::ledger_cash(&mut t, desk.t.ids.paper_account)
            .await
            .unwrap();
        assert_eq!(cash, dec!(25884.60));
        t.commit().await.unwrap();
    }
    let key: String = sqlx::query_scalar("SELECT source_key FROM desk.journal_transaction")
        .fetch_one(&desk.owner)
        .await
        .unwrap();
    assert_eq!(key, format!("opening:{}", desk.t.ids.paper_account));
    // The empty live account posts nothing.
    let mut t = desk.tx().await;
    let live = books::ledger_cash(&mut t, desk.t.ids.live_account)
        .await
        .unwrap();
    assert_eq!(live, Decimal::ZERO);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn ledger_post_execution_reproduces_the_fixture_journals_once(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk.run(1042, "full_team", "Open", 13, "approved").await;
    let facts = desk.fixture_facts(&run);
    let mut realized = Vec::new();
    for f in &facts {
        match desk.post(f).await {
            PostOutcome::Posted {
                lot_id,
                realized: r,
            } => {
                assert_eq!(lot_id.is_some(), f.side == Side::Buy);
                realized.push(r);
            }
            PostOutcome::AlreadyPosted => panic!("first delivery"),
        }
    }
    assert_eq!(realized, [dec!(0), dec!(0), dec!(19.55), dec!(8.25)]);
    for f in &facts {
        assert_eq!(desk.post(f).await, PostOutcome::AlreadyPosted);
    }

    let vector = load("contracts/test-vectors/accounting.json");
    for expected in vector["fixture_journals"].as_array().unwrap() {
        let Some(postings) = expected.get("postings") else {
            continue;
        };
        if expected["kind"] == "allocation" {
            continue;
        }
        let key = expected["source_key"].as_str().unwrap();
        let got: Vec<(String, String, Decimal)> = sqlx::query_as(
            "SELECT j.kind, p.ledger_account, p.amount FROM desk.journal_transaction j
               JOIN desk.posting p USING (tenant_id, journal_id)
              WHERE j.source_key = $1 ORDER BY p.line",
        )
        .bind(key)
        .fetch_all(&desk.owner)
        .await
        .unwrap();
        let want: Vec<(String, String, Decimal)> = postings
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                (
                    expected["kind"].as_str().unwrap().into(),
                    p[0].as_str().unwrap().into(),
                    parse_decimal(p[1].as_str().unwrap()).unwrap(),
                )
            })
            .collect();
        assert_eq!(got, want, "{key}");
        for m in expected["lot_matches"].as_array().into_iter().flatten() {
            let row: (i64, Decimal, Decimal, Decimal) = sqlx::query_as(
                "SELECT m.quantity, m.basis_usd, m.proceeds_usd, m.realized_usd
                   FROM desk.lot_match m JOIN desk.lot l USING (tenant_id, lot_id)
                  WHERE l.open_execution_id = $1 AND 'exec:' || m.close_execution_id = $2",
            )
            .bind(m["lot"].as_str().unwrap())
            .bind(key)
            .fetch_one(&desk.owner)
            .await
            .unwrap();
            let money = |k: &str| parse_decimal(m[k].as_str().unwrap()).unwrap();
            assert_eq!(
                row,
                (
                    m["quantity"].as_i64().unwrap(),
                    money("basis"),
                    money("proceeds"),
                    money("realized")
                )
            );
        }
    }
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.journal_transaction")
            .await,
        9
    );
    assert_eq!(
        desk.count("SELECT sum(quantity_open)::bigint FROM desk.lot")
            .await,
        0
    );
    let mut t = desk.tx().await;
    let cash = books::ledger_cash(&mut t, desk.t.ids.paper_account)
        .await
        .unwrap();
    assert_eq!(cash, dec!(25912.00));
    assert!(books::open_lots_fifo(
        &mut t,
        desk.t.ids.paper_account,
        desk.t.ids.mandate,
        "SYN:KITE"
    )
    .await
    .unwrap()
    .is_empty());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn ledger_overselling_is_a_conflict(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk.run(1042, "full_team", "Open", 13, "approved").await;
    let sell = desk.fact(&run, "X1", Side::Sell, 1, dec!(50), 20);
    let mut t = desk.tx().await;
    let err = books::post_execution(
        &mut t,
        desk.t.ids.tenant,
        desk.t.ids.paper_account,
        Environment::Paper,
        &sell,
    )
    .await
    .unwrap_err();
    assert!(matches!(err, StorageError::Conflict(_)), "{err}");
}

fn journal(key: &str, desk: &Desk) -> JournalEntry {
    let mut j = ledger::opening(desk.t.ids.paper_account, dec!(5), start());
    j.source_key = key.into();
    j.kind = JournalKind::Adjustment;
    j
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn ledger_insert_journal_is_idempotent_by_source_key(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let j = journal("adjustment:1", &desk);
    for expected in [true, false] {
        let mut t = desk.tx().await;
        let inserted = books::insert_journal(
            &mut t,
            desk.t.ids.tenant,
            desk.t.ids.paper_account,
            Environment::Paper,
            &j,
        )
        .await
        .unwrap();
        assert_eq!(inserted, expected);
        t.commit().await.unwrap();
    }
    // The first journal of an account brings its opening journal with it.
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.journal_transaction")
            .await,
        2
    );
    assert_eq!(desk.count("SELECT count(*) FROM desk.posting").await, 4);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn ledger_unbalanced_journal_cannot_commit(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let mut j = journal("adjustment:bad", &desk);
    j.postings.pop();
    let mut t = desk.tx().await;
    books::insert_journal(
        &mut t,
        desk.t.ids.tenant,
        desk.t.ids.paper_account,
        Environment::Paper,
        &j,
    )
    .await
    .unwrap();
    let err = t.commit().await.unwrap_err();
    assert!(err.to_string().contains("not balanced"), "{err}");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn ledger_is_tenant_isolated(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let other = second_tenant(&desk.owner).await;
    let mut t = desk.tx().await;
    let err = books::ledger_cash(&mut t, other.ids.paper_account)
        .await
        .unwrap_err();
    assert!(matches!(err, StorageError::NotFound(_)), "{err}");
    let err = summary::account_summary(&mut t, other.ids.paper_account)
        .await
        .unwrap_err();
    assert!(matches!(err, StorageError::NotFound(_)), "{err}");
}

// ---- usage ------------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn usage_reserve_admits_within_both_budgets_and_dedupes(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk
        .run(1042, "full_team", "Researching", 2, "pending_approval")
        .await;
    let tenant = desk.t.ids.tenant;
    let req = desk.reservation(&run, RoleKey::Coordinator, dec!(0.60));
    let first = usage::reserve(&desk.api, tenant, req.clone())
        .await
        .unwrap();
    let again = usage::reserve(&desk.api, tenant, req).await.unwrap();
    assert_eq!(first.reservation_id, again.reservation_id);
    assert_eq!(first.state, "held");
    assert_eq!(desk.budget("run").await, (dec!(0), dec!(0.60)));
    assert_eq!(desk.budget("day").await, (dec!(0), dec!(0.60)));
    let day: String =
        sqlx::query_scalar("SELECT scope_key FROM desk.usage_budget WHERE scope = 'day'")
            .fetch_one(&desk.owner)
            .await
            .unwrap();
    assert_eq!(day, format!("2026-11-20|{}", desk.t.ids.mandate));

    // The run cap (1.00) refuses the next reservation and nothing is written.
    let err = usage::reserve(
        &desk.api,
        tenant,
        desk.reservation(&run, RoleKey::NewsAnalyst, dec!(0.41)),
    )
    .await
    .unwrap_err();
    assert_eq!(error_code(err), ErrorCode::BudgetExhausted);
    assert_eq!(desk.budget("run").await, (dec!(0), dec!(0.60)));
    usage::reserve(
        &desk.api,
        tenant,
        desk.reservation(&run, RoleKey::NewsAnalyst, dec!(0.40)),
    )
    .await
    .unwrap();

    // The day budget (3.00) is shared by the mandate's runs.
    desk.exec("UPDATE desk.usage_budget SET settled_usd = 1.5, limit_usd = 3 WHERE scope = 'day'")
        .await;
    let second = desk
        .run(1043, "full_team", "Researching", 2, "pending_approval")
        .await;
    let err = usage::reserve(
        &desk.api,
        tenant,
        desk.reservation(&second, RoleKey::Coordinator, dec!(0.51)),
    )
    .await
    .unwrap_err();
    assert_eq!(error_code(err), ErrorCode::BudgetExhausted);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn usage_concurrent_reservations_never_exceed_the_run_budget(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk
        .run(1042, "full_team", "Researching", 2, "pending_approval")
        .await;
    let calls = RoleKey::ALL.into_iter().take(4).map(|role| {
        usage::reserve(
            &desk.api,
            desk.t.ids.tenant,
            desk.reservation(&run, role, dec!(0.40)),
        )
    });
    let results = futures::future::join_all(calls).await;
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 2);
    assert_eq!(desk.budget("run").await, (dec!(0), dec!(0.80)));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn usage_pending_keeps_the_reservation_and_is_never_zero(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk
        .run(1042, "full_team", "Researching", 2, "pending_approval")
        .await;
    let first = desk.start(&run, RoleKey::NewsAnalyst, dec!(0.12), 1).await;
    // "final" without any cost is unknown billing.
    for finality in [Finality::Pending, Finality::Final] {
        let out = desk.settle(first, settle_as(finality)).await.unwrap();
        assert_eq!((out.finality, out.cost), (Finality::Pending, None));
    }
    assert_eq!(desk.budget("run").await, (dec!(0), dec!(0.12)));
    assert_eq!(
        desk.count(
            "SELECT count(*) FROM desk.usage_attempt WHERE reported_cost_usd IS NOT NULL
              OR estimated_cost_usd IS NOT NULL"
        )
        .await,
        0
    );
    // A retry is a new attempt; the reservation stays held for the unknown one.
    let retry = desk.start(&run, RoleKey::NewsAnalyst, dec!(0.12), 2).await;
    assert_ne!(first, retry);
    let out = desk.settle(retry, reported(dec!(0.12))).await.unwrap();
    assert_eq!(out.cost.as_deref(), Some("0.12"));
    assert_eq!(desk.budget("run").await, (dec!(0.12), dec!(0.12)));
    // Replaying the same settlement changes nothing; a different one conflicts.
    desk.settle(retry, reported(dec!(0.12))).await.unwrap();
    let err = desk.settle(retry, reported(dec!(0.13))).await.unwrap_err();
    assert!(matches!(err, StorageError::Conflict(_)), "{err}");
    assert_eq!(desk.budget("day").await, (dec!(0.12), dec!(0.12)));
    // The late bill resolves the pending attempt and releases the hold.
    desk.settle(first, reported(dec!(0.0157))).await.unwrap();
    assert_eq!(desk.budget("run").await, (dec!(0.1357), dec!(0)));
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.usage_reservation WHERE state = 'settled'")
            .await,
        1
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn usage_estimates_unbilled_failures_and_overruns(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk
        .run(1042, "full_team", "Researching", 2, "pending_approval")
        .await;
    let failed = desk.start(&run, RoleKey::Coordinator, dec!(0.30), 1).await;
    desk.settle(failed, settle_as(Finality::FailedUnbilled))
        .await
        .unwrap();
    assert_eq!(desk.budget("run").await, (dec!(0), dec!(0)));
    // Retrying a released reservation holds it again.
    let retry = desk.start(&run, RoleKey::Coordinator, dec!(0.30), 2).await;
    assert_eq!(desk.budget("run").await, (dec!(0), dec!(0.30)));
    let mut s = settle_as(Finality::Final);
    s.estimated_cost = Some(dec!(1.10));
    s.tool_charges = Some(dec!(0.05));
    let out = desk.settle(retry, s).await.unwrap();
    assert_eq!(out.cost.as_deref(), Some("1.15"));
    // The overrun is recorded and blocks further spend.
    assert_eq!(desk.budget("run").await, (dec!(1.15), dec!(0)));
    let err = usage::reserve(
        &desk.api,
        desk.t.ids.tenant,
        desk.reservation(&run, RoleKey::Challenger, dec!(0.01)),
    )
    .await
    .unwrap_err();
    assert_eq!(error_code(err), ErrorCode::BudgetExhausted);
}

// ---- settlement and receipts ------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn settlement_full_team_is_provisional_until_the_review_then_matches_the_checker(
    pool: PgPool,
) {
    let desk = Desk::new(pool).await;
    let run = desk.run(1042, "full_team", "Open", 23, "approved").await;
    desk.spend_fixture_roles(&run).await;
    // Neither terminal nor closed: nothing to settle.
    assert_eq!(desk.settle_receipt(&run).await, None);
    desk.book_fixture_trade(&run).await;
    desk.exec("UPDATE desk.workflow_run SET status = 'Closed'")
        .await;

    assert_eq!(desk.settle_receipt(&run).await, Some(1));
    let provisional = desk.latest(&run).await;
    assert_eq!(provisional["status"], "provisional");
    assert_eq!(provisional["reconciled_at"], Value::Null);
    assert_eq!(desk.settle_receipt(&run).await, None, "unchanged");
    assert_eq!(desk.summary().await["net_trade_contribution"], "0.00");

    let ticket = Some("Test the scale-out threshold.");
    assert_eq!(desk.review(&run, ticket).await, (2, "final".into()));
    assert_eq!(desk.review(&run, ticket).await, (2, "final".into()));
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.research_ticket")
            .await,
        1
    );

    let r = desk.latest(&run).await;
    let session = load("fixtures/earnings-session/session.json");
    for (key, value) in session["expected_receipt"].as_object().unwrap() {
        if !key.starts_with('$') {
            assert_eq!(&r[key], value, "{key}");
        }
    }
    assert_eq!(r["receipt_kind"], "trade");
    assert_eq!(r["execution_source"], "simulation");
    assert_eq!(r["decision_id"], json!(run.decision));
    assert_eq!(r["usage"].as_array().unwrap().len(), 9);
    assert_eq!(r["usage"][1]["role"], "news_analyst");
    assert_eq!(r["usage"][1]["cost"], "0.12");
    assert_eq!(r["approved_terms"]["quantity"], 40);
    assert_eq!(r["protection"]["uncovered_qty"], 0);
    assert_eq!(r["reconciled_at"], "2026-11-20T15:23:00Z");
    assert_eq!(
        r["selected_strategy"]["implementation_shortfall"]["average_entry_price"],
        "50.03"
    );
    assert_eq!(r["adjustments"], json!([]));

    assert_eq!(
        desk.count("SELECT count(*) FROM desk.charge_allocation")
            .await,
        2
    );
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.journal_transaction WHERE kind = 'model_charge'")
            .await,
        9
    );
    assert_eq!(
        desk.decimal(
            "SELECT sum(amount) FROM desk.posting WHERE ledger_account = 'expense:research:llm'"
        )
        .await,
        dec!(0.84)
    );
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.trace_event WHERE event_type = 'receipt.published'")
            .await,
        2
    );

    let summary = desk.summary().await;
    assert_eq!(summary["cash"], "25912.00");
    assert_eq!(summary["equity"], "25912.00");
    assert_eq!(summary["net_trade_contribution"], "26.40");
    assert_eq!(summary["closed_trades"], 1);
    assert_eq!(summary["open_shares"], 0);

    let p = desk.performance().await;
    assert_eq!(
        [
            &p["gross_realized"],
            &p["broker_fees"],
            &p["model_charges"],
            &p["other_costs"],
            &p["net_contribution"],
            &p["unallocated_research"]
        ],
        ["27.80", "0.40", "0.84", "0.16", "26.40", "0.00"]
    );
    assert_eq!(
        p["by_strategy"],
        json!([{"strategy_label": "Event continuation v3", "closed_trades": 1,
                "gross": "27.80", "broker_fees": "0.40", "model_and_other": "1.00",
                "other_costs": "0.16", "net": "26.40"}])
    );

    let mut t = desk.tx().await;
    let rows = summary::receipts_list(&mut t, desk.t.ids.paper_account)
        .await
        .unwrap();
    let rows = serde_json::to_value(rows).unwrap();
    assert_eq!(rows[0]["display_id"], "R-1042");
    assert_eq!(rows[0]["broker_cash_change"], "27.40");
    assert_eq!(rows[0]["net_contribution"], "26.40");
    assert_eq!(rows[0]["receipt_status"], "final");
    let trade: TradeId = rows[0]["trade_id"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        receipts::by_trade(&mut t, trade, None)
            .await
            .unwrap()
            .unwrap(),
        r
    );
    assert_eq!(
        receipts::revision(&mut t, run.id, Some(1))
            .await
            .unwrap()
            .unwrap(),
        provisional
    );

    let history = summary::equity_history(&mut t, desk.t.ids.paper_account, "1W")
        .await
        .unwrap();
    assert_eq!(history.end, dec!(25912.00));

    let (display_id, export) = receipts::export(&mut t, run.id).await.unwrap().unwrap();
    assert_eq!(display_id, "R-1042");
    assert_eq!(export["run_id"], "R-1042");
    assert_eq!(export["run_uuid"], json!(run.id));
    assert_eq!(export["mode"], "paper");
    assert_eq!(export["quantity"], 40);
    assert_eq!(export["strategy"], "Event continuation v3");
    assert_eq!(export["profile_revisions"][0]["role"], "Coordinator");
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("R-1042-receipt.json");
    std::fs::write(&out, export.to_string()).unwrap();
    let check = std::process::Command::new("python3")
        .arg(root().join("docs/requirements/appendix/check_receipt.py"))
        .arg(root().join("docs/requirements/appendix/fixture.json"))
        .arg(&out)
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn settlement_baseline_finalizes_at_close_without_the_shared_pool(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk.run(1042, "baseline", "Closed", 23, "approved").await;
    desk.book_fixture_trade(&run).await;
    assert_eq!(desk.settle_receipt(&run).await, Some(1));
    let r = desk.latest(&run).await;
    assert_eq!(r["status"], "final");
    assert_eq!(r["llm_total"], "0.00");
    assert_eq!(r["other_allocated"], "0.16");
    assert_eq!(r["net_contribution"], "27.24");
    assert_eq!(r["opening_broker_cash"], "2050.00");

    // A second trade of the mandate opens with the first one's result.
    let next = desk.run(1043, "baseline", "Closed", 23, "approved").await;
    let mut buy = desk.fact(&next, "N1", Side::Buy, 1, dec!(50), 12);
    buy.fee = Decimal::ZERO;
    desk.post(&buy).await;
    desk.exec(
        "INSERT INTO desk.position_episode (tenant_id, episode_id, account_id, environment,
           mandate_id, run_id, instrument_id, strategy_version_id, exit_policy, held_qty,
           desired_protective_qty, confirmed_protective_qty, state, opened_at, closed_at)
         SELECT tenant_id, gen_random_uuid(), account_id, environment, mandate_id, run_id,
           'SYN:KITE', 'event-continuation@3', '{}', 0, 0, 0, 'closed', now(), now()
           FROM desk.workflow_run WHERE display_id = 'R-1043'",
    )
    .await;
    desk.settle_receipt(&next).await;
    assert_eq!(desk.latest(&next).await["opening_broker_cash"], "2077.40");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn settlement_declined_run_is_research_overhead(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk
        .run(1042, "full_team", "Review ready", 10, "declined")
        .await;
    let attempt = desk.start(&run, RoleKey::Coordinator, dec!(0.04), 1).await;
    desk.settle(attempt, reported(dec!(0.04))).await.unwrap();
    desk.exec("UPDATE desk.workflow_run SET status = 'Declined'")
        .await;
    assert_eq!(desk.settle_receipt(&run).await, Some(1));
    let r = desk.latest(&run).await;
    assert_eq!(r["receipt_kind"], "declined");
    assert_eq!(r["status"], "final");
    assert_eq!(r["llm_total"], "0.04");
    assert_eq!(r["net_contribution"], "0.00");
    assert_eq!(r["trade_id"], Value::Null);
    assert_eq!(r["execution_source"], "none");
    assert_eq!(r["evidence_at_decision"], json!(["release-v1"]));
    assert_eq!(
        r["reason"],
        "User declined the proposal. No order was submitted."
    );
    assert_eq!(
        desk.count("SELECT count(*) FROM desk.charge_allocation")
            .await,
        0
    );
    let p = desk.performance().await;
    assert_eq!(p["unallocated_research"], "0.04");
    assert_eq!(p["model_charges"], "0.00");
    assert_eq!(p["closed_trades"], 0);
    let mut t = desk.tx().await;
    let rows = summary::receipts_list(&mut t, desk.t.ids.paper_account)
        .await
        .unwrap();
    assert_eq!(rows[0].net_contribution, None);
    assert_eq!(rows[0].broker_cash_change, None);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn settlement_late_cost_publishes_a_new_revision(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk
        .run(1042, "full_team", "Abstained", 6, "rejected")
        .await;
    desk.exec("UPDATE desk.workflow_run SET reason = 'Research deadline reached.'")
        .await;
    let attempt = desk.start(&run, RoleKey::NewsAnalyst, dec!(0.12), 1).await;
    // Usage settlement of a finished run publishes by itself.
    desk.settle(attempt, settle_as(Finality::Pending))
        .await
        .unwrap();
    let first = desk.latest(&run).await;
    assert_eq!(
        (&first["revision"], &first["status"]),
        (&json!(1), &json!("provisional"))
    );
    assert_eq!(first["usage"][0]["cost"], "0.12", "reserved, never zero");
    assert_eq!(first["usage"][0]["finality"], "pending");
    assert_eq!(first["llm_total"], "0.00");
    assert_eq!(first["reason"], "Research deadline reached.");
    assert_eq!(desk.performance().await["pending_cost_attempts"], 1);

    desk.settle(attempt, reported(dec!(0.11))).await.unwrap();
    let second = desk.latest(&run).await;
    assert_eq!(
        (&second["revision"], &second["status"]),
        (&json!(2), &json!("final"))
    );
    assert_eq!(second["llm_total"], "0.11");

    // A charge arriving after the final receipt is linked as an adjustment.
    let late = desk.start(&run, RoleKey::NewsAnalyst, dec!(0.12), 2).await;
    desk.settle(late, reported(dec!(0.02))).await.unwrap();
    let third = desk.latest(&run).await;
    assert_eq!(third["llm_total"], "0.13");
    assert_eq!(third["adjustments"][0]["supersedes_revision"], 2);
    assert_eq!(
        desk.count(
            "SELECT count(*) FROM desk.receipt_revision v JOIN desk.trace_event e
               ON e.event_id = v.adjusting_event_id WHERE v.revision = 3"
        )
        .await,
        1
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn ledger_fee_correction_adds_to_the_original_fee_once(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk.run(1042, "baseline", "Closed", 23, "approved").await;
    desk.book_fixture_trade(&run).await;
    desk.settle_receipt(&run).await;
    // The broker reports a further 0.05 on X2 (not a replacement of its 0.10).
    let mut extra = desk.fact(&run, "X2", Side::Sell, 15, dec!(50.60), 23);
    extra.fee = dec!(0.05);
    for expected in [true, false] {
        let mut t = desk.tx().await;
        let posted = books::post_fee_correction(
            &mut t,
            desk.t.ids.tenant,
            desk.t.ids.paper_account,
            Environment::Paper,
            &extra,
            "c1",
        )
        .await
        .unwrap();
        assert_eq!(posted, expected);
        t.commit().await.unwrap();
    }
    let mut t = desk.tx().await;
    let cash = books::ledger_cash(&mut t, desk.t.ids.paper_account)
        .await
        .unwrap();
    assert_eq!(cash, dec!(25911.95));
    t.commit().await.unwrap();

    assert_eq!(desk.settle_receipt(&run).await, Some(2));
    let r = desk.latest(&run).await;
    assert_eq!(r["broker_fees"], "0.45");
    assert_eq!(r["net_contribution"], "27.19");
    assert_eq!(r["adjustments"][0]["previous_net_contribution"], "27.24");
    assert_eq!(desk.performance().await["broker_fees"], "0.45");
}

// ---- summary ----------------------------------------------------------------------------------

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn summary_of_a_fresh_install_matches_the_example(pool: PgPool) {
    let desk = Desk::new(pool).await;
    desk.run(1042, "full_team", "Review ready", 10, "pending_approval")
        .await;
    let example = load("contracts/examples/fresh-install.json");
    let got = desk.summary().await;
    for (key, value) in example["getAccountSummary"].as_object().unwrap() {
        if value == "<int>" {
            assert!(got[key].is_i64(), "{key}");
        } else {
            assert_eq!(&got[key], value, "{key}");
        }
    }
    assert_eq!(got["data_age_ms"], 0);
    assert_eq!(desk.performance().await, example["getPerformance"]);
    let mut t = desk.tx().await;
    assert!(summary::receipts_list(&mut t, desk.t.ids.paper_account)
        .await
        .unwrap()
        .is_empty());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn summary_marks_open_shares_and_reports_health(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let run = desk
        .run(1042, "full_team", "Partial fill", 12, "approved")
        .await;
    desk.post(&desk.fact(&run, "E1", Side::Buy, 16, dec!(50), 12))
        .await;
    desk.exec(
        "UPDATE desk.account SET available_usd = 23881.60, reserved_usd = 1202.90
          WHERE environment = 'paper'",
    )
    .await;
    let mark = desk
        .decimal("SELECT price_usd FROM desk.mark WHERE session_id = 'earnings-session-v1' AND instrument_id = 'SYN:KITE' AND bar = 12")
        .await;
    let s = desk.summary().await;
    assert_eq!(s["cash"], "25084.50");
    assert_eq!(s["reserved"], "1202.90");
    assert_eq!(s["open_shares"], 16);
    assert_eq!(
        s["equity"],
        domain::money::fmt2(dec!(25084.50) + dec!(16) * mark)
    );
    assert_eq!(s["partial_fill_unprotected"], true);
    assert_eq!(s["connection_health"], "ok");

    desk.exec(
        "INSERT INTO desk.reconciliation_break (tenant_id, break_id, account_id, environment, kind,
           severity, details)
         SELECT tenant_id, gen_random_uuid(), account_id, environment, 'cash_mismatch', 'critical',
           '{}' FROM desk.account WHERE environment = 'paper'",
    )
    .await;
    assert_eq!(desk.summary().await["connection_health"], "degraded");
    desk.exec(
        "INSERT INTO desk.account_writer_lease (tenant_id, account_id, environment, writer_epoch,
           owner_id, lease_expires_at)
         SELECT tenant_id, account_id, environment, 1, 'w', now() - interval '2 minutes'
           FROM desk.account WHERE environment = 'paper'",
    )
    .await;
    assert_eq!(desk.summary().await["connection_health"], "disconnected");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn summary_equity_history_reproduces_the_vector(pool: PgPool) {
    let desk = Desk::new(pool).await;
    let vector = load("contracts/test-vectors/numeric.json");
    let vector = &vector["equity_history"];
    let mut t = desk.tx().await;
    for case in vector["fresh"].as_array().unwrap() {
        let range = case["range"].as_str().unwrap();
        let h = summary::equity_history(&mut t, desk.t.ids.paper_account, range)
            .await
            .unwrap();
        let wire = serde_json::to_value(&h).unwrap();
        let n = usize::try_from(case["n"].as_u64().unwrap()).unwrap();
        assert_eq!(wire["points"], json!(vec![&case["point"]; n]), "{range}");
        assert_eq!(wire["end"], case["end"]);
        assert_eq!(wire["axis_labels"], case["axis_labels"]);
        assert_eq!(wire["illustrative"], false);
    }
    let traded = &vector["traded"];
    for fill in traded["fills"].as_array().unwrap() {
        let text = |key: &str| fill[key].as_str().unwrap();
        let fact = ExecutionFact {
            execution_id: text("execution_id").into(),
            instrument_id: text("instrument_id").into(),
            side: match text("side") {
                "buy" => Side::Buy,
                _ => Side::Sell,
            },
            qty: fill["quantity"].as_i64().unwrap(),
            price: parse_decimal(text("price")).unwrap(),
            fee: parse_decimal(text("fee")).unwrap(),
            at: text("at").parse().unwrap(),
            mandate_id: desk.t.ids.mandate,
            run_id: None,
        };
        books::post_execution(
            &mut t,
            desk.t.ids.tenant,
            desk.t.ids.paper_account,
            Environment::Paper,
            &fact,
        )
        .await
        .unwrap();
    }
    let range = traded["range"].as_str().unwrap();
    let h = summary::equity_history(&mut t, desk.t.ids.paper_account, range)
        .await
        .unwrap();
    let wire = serde_json::to_value(&h).unwrap();
    for key in ["points", "end", "axis_labels"] {
        assert_eq!(wire[key], traded[key], "{key}");
    }
    assert_eq!(wire["illustrative"], false);
    let err = summary::equity_history(&mut t, desk.t.ids.paper_account, "1Y")
        .await
        .unwrap_err();
    assert_eq!(error_code(err), ErrorCode::Validation);
}
