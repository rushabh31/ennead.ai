//! Fix wave REC: break auto-resolution (CA-12) and the end-of-session statement (CA-15).
// The shared harness is included read-only; not every helper is used here.
#[path = "b1/support.rs"]
mod support;

use brokers::BrokerFill;
use execution::Side;
use sqlx::PgPool;
use storage::reconcile;
use support::*;

/// A run at `bar` holding 16 SYN:KITE bought at 50.00 for a 0.10 fee.
async fn holding(w: &World, bar: u32) -> Run {
    storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "w1")
        .await
        .expect("lease");
    let run = w.run(2001, bar, "approved").await;
    let entry = w.entry(&run).await;
    let fill = BrokerFill {
        execution_id: "E1".into(),
        client_order_id: Some(entry.client),
        side: Side::Buy,
        qty: 16,
        price: dec("50.00"),
        fee: dec("0.10"),
        venue_time: at(12),
        raw_digest: "sha256:raw".into(),
        symbol: None,
    };
    storage::booking::book_execution(&w.pool, w.tenant(), w.account(), World::ENV, &fill, None)
        .await
        .expect("book");
    run
}

/// Compares a venue that opened with 1000.00 and now shows `cash` and `qty` shares.
async fn compare(w: &World, run: &Run, cash: &str, qty: i64) -> bool {
    reconcile::compare_venue(
        &w.pool,
        w.tenant(),
        w.account(),
        run.id,
        dec("1000.00"),
        dec(cash),
        &[("SYN:KITE".to_string(), qty)],
    )
    .await
    .expect("compare")
}

/// The condition under which T1 answers 409 PAUSED.
async fn critical_open(w: &World) -> i64 {
    w.count(
        "SELECT count(*) FROM desk.reconciliation_break
          WHERE status = 'open' AND severity = 'critical'",
    )
    .await
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_clean_venue_comparison_resolves_the_venue_breaks(owner: PgPool) {
    let w = world(owner).await;
    let run = holding(&w, 12).await;
    // The venue charged 0.50 that was never booked, and reports one share less.
    assert!(!compare(&w, &run, "199.40", 15).await);
    assert_eq!(critical_open(&w).await, 2);

    storage::booking::book_fee_correction(&w.pool, w.tenant(), run.id, "E1", dec("0.50"))
        .await
        .expect("correction");
    assert!(compare(&w, &run, "199.40", 16).await);
    assert!(w.open_breaks().await.is_empty());
    assert_eq!(critical_open(&w).await, 0);
    assert_eq!(
        w.count(
            "SELECT count(*) FROM desk.reconciliation_break
              WHERE status = 'resolved' AND resolved_at IS NOT NULL AND resolved_by IS NULL
                AND disposition IS NOT NULL"
        )
        .await,
        2
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_clean_sweep_resolves_position_breaks_it_opened(owner: PgPool) {
    let w = world(owner).await;
    holding(&w, 12).await;
    let lots = |delta: i32| {
        let owner = w.owner.clone();
        async move {
            sqlx::query("UPDATE desk.lot SET quantity_open = quantity_open + $1")
                .bind(delta)
                .execute(&owner)
                .await
                .expect("lot");
        }
    };
    lots(-1).await;
    reconcile::sweep(&w.pool, w.tenant(), w.account())
        .await
        .expect("sweep");
    assert_eq!(
        w.open_breaks().await,
        vec![("position_mismatch".into(), "critical".into())]
    );
    lots(1).await;
    let report = reconcile::sweep(&w.pool, w.tenant(), w.account())
        .await
        .expect("sweep");
    assert!(
        report.balanced && report.open_breaks.is_empty(),
        "{report:?}"
    );
}

const STATEMENTS: &str =
    "SELECT count(*) FROM desk.activity WHERE message LIKE 'End-of-session statement R-2001:%'";

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn session_close_records_one_statement(owner: PgPool) {
    let w = world(owner).await;
    let run = holding(&w, 12).await;
    assert!(compare(&w, &run, "199.90", 16).await);
    assert_eq!(w.count(STATEMENTS).await, 0, "the session is still open");

    sqlx::query("UPDATE desk.run_clock SET bar = last_bar WHERE run_id = $1")
        .bind(run.id.as_uuid())
        .execute(&w.owner)
        .await
        .expect("close");
    assert!(compare(&w, &run, "199.90", 16).await);
    assert!(compare(&w, &run, "199.90", 16).await);
    assert_eq!(w.count(STATEMENTS).await, 1);
    assert_eq!(
        w.text("SELECT message FROM desk.activity WHERE message LIKE 'End-of-session%'")
            .await,
        "End-of-session statement R-2001: balanced. Cash change: venue -800.10, books -800.10. \
         Shares: venue SYN:KITE 16, books SYN:KITE 16."
    );
}

/// Disposition against real T1 admission. The harness is copied from `admission_trading.rs`.
mod t1 {
    use domain::enums::{Environment, FixtureId, RunVariant};
    use domain::error::{ErrorCode, RetryClass};
    use domain::ids::{MandateId, RunId};
    use domain::proposal::Proposal;
    use domain::time::SystemClock;
    use serde_json::json;
    use sqlx::PgPool;
    use std::path::PathBuf;
    use storage::admission::{accept, ApproveInput};
    use storage::decisions::{self, DecisionStatus, PrincipalCtx, SubmitContext};
    use storage::reconcile::{self, DisposeInput, Disposition};
    use storage::research::{self, ResearchData};
    use storage::testkit::{role_pool, seeded, SeededTenant};
    use storage::{orders, tx, StorageError};
    use uuid::Uuid;

    fn repo(dir: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(dir)
    }

    struct Desk {
        owner: PgPool,
        api: PgPool,
        t: SeededTenant,
        data: ResearchData,
    }

    async fn desk(owner: PgPool) -> Desk {
        let t = seeded(&owner).await;
        let api = role_pool(&owner, "desk_api").await;
        let data = ResearchData::load(
            &repo("fixtures"),
            &repo("strategies"),
            FixtureId::EarningsSession,
        )
        .unwrap();
        Desk {
            owner,
            api,
            t,
            data,
        }
    }

    impl Desk {
        fn who(&self) -> PrincipalCtx {
            PrincipalCtx {
                tenant: self.t.ids.tenant,
                user: Some(self.t.ids.user),
            }
        }

        async fn count(&self, sql: &str) -> i64 {
            sqlx::query_scalar(sql)
                .fetch_one(&self.owner)
                .await
                .unwrap()
        }

        /// A run waiting for its decision, as `start_run` leaves a research run.
        async fn run(&self, mandate: MandateId, number: u32) -> RunId {
            let versions: Vec<(String, String)> = self
                .data
                .manifests
                .iter()
                .map(|m| (m.strategy_version_id.clone(), m.content_digest.clone()))
                .collect();
            let snapshot = market::freeze(&self.data.fx, self.data.fx.decision_cutoff, &versions);
            sqlx::query(
                "INSERT INTO desk.snapshot (snapshot_id, session_id, as_of, manifest, digest)
                 VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
            )
            .bind(&snapshot.snapshot_id)
            .bind(&snapshot.session_id)
            .bind(snapshot.as_of)
            .bind(serde_json::to_value(&snapshot).unwrap())
            .bind(&snapshot.digest)
            .execute(&self.owner)
            .await
            .unwrap();
            let run = RunId::new_v4();
            sqlx::query(
                "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
                   mandate_id, mandate_revision, variant, fixture, trigger, snapshot_id, status,
                   profile_pins, idempotency_key, request_hash, created_at)
                 VALUES ($1,$2,$3,$4,'paper',$5,1,'full_team','earnings-session','test',$6,
                   'Researching','[]',$3,'h',now())",
            )
            .bind(self.t.ids.tenant.as_uuid())
            .bind(run.as_uuid())
            .bind(format!("R-{number}"))
            .bind(self.t.ids.paper_account.as_uuid())
            .bind(mandate.as_uuid())
            .bind(&snapshot.snapshot_id)
            .execute(&self.owner)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, pace_mode,
                   awaiting)
                 VALUES ($1,$2,'simulated',$3,'stream','decision')",
            )
            .bind(self.t.ids.tenant.as_uuid())
            .bind(run.as_uuid())
            .bind(self.data.fx.session_start)
            .execute(&self.owner)
            .await
            .unwrap();
            run
        }

        /// The proposal the research worker would submit for the run.
        async fn proposal(&self, run: RunId) -> Proposal {
            let mut t = tx::scoped_read(&self.api, self.t.ids.tenant).await.unwrap();
            let record = research::run_record(&mut t, run).await.unwrap();
            let m = research::mandate_state(&mut t, record.mandate_id, None, Some(run))
                .await
                .unwrap();
            let (screen, ranking, _) = self.data.rank(&m.policy);
            let assessment =
                research::assess(&self.data, &screen, &ranking, &m, RunVariant::FullTeam).unwrap();
            let (_, sizing) = assessment.sizing.expect("sized");
            let selected = ranking.selected.as_ref().unwrap();
            let manifest = self
                .data
                .manifest(&selected.input.strategy_version)
                .unwrap();
            strategy::build_proposal(&strategy::BaselineContext {
                fx: &self.data.fx,
                manifest: &manifest,
                ranking: &ranking,
                sizing: &sizing,
                run_id: run,
                account_id: record.account_id,
                mandate_id: record.mandate_id,
                mandate_revision: record.mandate_revision,
                policy_digest: m.policy_digest.clone(),
                snapshot: &record.snapshot,
                variant: RunVariant::FullTeam,
                expected_model_cost: self.data.expected_model_cost(RunVariant::FullTeam),
            })
            .unwrap()
        }

        /// A pending decision on the seeded mandate and the matching approval request.
        async fn pending(&self, number: u32) -> ApproveInput {
            let run = self.run(self.t.ids.mandate, number).await;
            let proposal = self.proposal(run).await;
            let account = proposal.account_id;
            let out = decisions::submit_proposal(
                &self.api,
                self.t.ids.tenant,
                proposal.run_id,
                proposal,
                SubmitContext::default(),
                &SystemClock,
            )
            .await
            .unwrap();
            assert_eq!(out.status, DecisionStatus::PendingApproval);
            ApproveInput {
                decision_id: out.decision_id,
                proposal_digest: out.proposal_digest,
                account_id: account,
                environment: Environment::Paper,
                expires_at: out.expires_at,
                idem_key: format!("approve-{number}"),
            }
        }

        async fn approve(
            &self,
            input: ApproveInput,
        ) -> Result<decisions::DispositionDto, StorageError> {
            accept(&self.api, &self.who(), input, false).await
        }

        /// Opens a break and has the operator disposition it.
        async fn dispositioned(&self, severity: &str, key: &str) {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO desk.reconciliation_break
                   (tenant_id, break_id, account_id, environment, kind, severity, details)
                 VALUES ($1,$2,$3,'paper','cash_mismatch',$4,$5)",
            )
            .bind(self.t.ids.tenant.as_uuid())
            .bind(id)
            .bind(self.t.ids.paper_account.as_uuid())
            .bind(severity)
            .bind(json!({ "ref": format!("venue:{id}") }))
            .execute(&self.owner)
            .await
            .unwrap();
            let input = DisposeInput {
                disposition: Disposition::WrittenOff,
                reason: "Written off after review.".into(),
                user: self.t.ids.user,
                idempotency_key: key.into(),
                request_hash: "h".into(),
            };
            reconcile::dispose_break(
                &self.api,
                self.t.ids.tenant,
                self.t.ids.paper_account,
                id,
                input,
            )
            .await
            .unwrap();
        }

        async fn resume(&self) {
            orders::pause_account(
                &self.api,
                &self.who(),
                self.t.ids.paper_account,
                "Books checked.",
                "resume-0001",
                false,
            )
            .await
            .unwrap();
        }
    }

    const INTENTS: &str = "SELECT COUNT(*) FROM desk.order_intent";
    const PAUSES: &str = "SELECT COUNT(*) FROM desk.pause_event WHERE action = 'pause'";

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn writing_off_a_critical_break_keeps_entries_blocked_until_resume(owner: PgPool) {
        let d = desk(owner).await;
        let input = d.pending(2001).await;
        d.dispositioned("critical", "dispose-0001").await;
        let refused = d.approve(input.clone()).await;
        let Err(StorageError::Api(error)) = refused else {
            panic!("admitted after a disposition: {refused:?}");
        };
        assert_eq!(
            (error.code, error.retry_class),
            (ErrorCode::Paused, RetryClass::AfterReconcile)
        );
        assert_eq!(d.count(INTENTS).await, 0);
        assert_eq!(d.count(PAUSES).await, 1);
        // A second disposition on a paused account does not pause it again.
        d.dispositioned("critical", "dispose-0002").await;
        assert_eq!(d.count(PAUSES).await, 1);

        d.resume().await;
        d.approve(input).await.unwrap();
        assert_eq!(d.count(INTENTS).await, 1);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_warning_disposition_does_not_pause(owner: PgPool) {
        let d = desk(owner).await;
        let input = d.pending(2001).await;
        d.dispositioned("warning", "dispose-0001").await;
        assert_eq!(d.count(PAUSES).await, 0);
        d.approve(input).await.unwrap();
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_statement_that_returns_to_an_earlier_result_is_recorded_again(owner: PgPool) {
    let w = world(owner).await;
    let run = holding(&w, 23).await;
    for (cash, expected) in [("199.90", 1), ("199.40", 2), ("199.40", 2), ("199.90", 3)] {
        compare(&w, &run, cash, 16).await;
        assert_eq!(w.count(STATEMENTS).await, expected, "after {cash}");
    }
}

#[test]
fn usage_money_is_read_from_strings_only() {
    use serde_json::json;
    use storage::usage::{AttemptSettle, Reconcile};
    let reconcile = |cost: serde_json::Value| {
        serde_json::from_value::<Reconcile>(
            json!({"finality": "final", "cost_usd": cost, "provider_request_id": null}),
        )
    };
    assert!(reconcile(json!("0.0157")).is_ok());
    assert!(reconcile(json!(0.0157)).is_err());
    assert!(reconcile(json!(1)).is_err());
    let settle = |field: &str, value: serde_json::Value| {
        let mut body = json!({"finality": "final", "raw_usage": null});
        body[field] = value;
        serde_json::from_value::<AttemptSettle>(body)
    };
    for field in ["tool_charges", "estimated_cost", "reported_cost"] {
        assert!(settle(field, json!("0.01")).is_ok(), "{field}");
        assert!(settle(field, serde_json::Value::Null).is_ok(), "{field}");
        assert!(settle(field, json!(0.01)).is_err(), "{field}");
    }
    assert!(serde_json::from_value::<AttemptSettle>(
        json!({"finality": "pending", "raw_usage": null})
    )
    .is_ok());
}
