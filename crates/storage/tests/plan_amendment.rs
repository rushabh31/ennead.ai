//! Ennead_8 plan negotiation (A §4.2, §4.3, §5.3): plan options, the T1 override and the
//! `desk.decision_amendment` insert point. Handlers run as `desk_api` / `desk_worker`; the owner
//! pool only seeds and inspects.
use domain::enums::{Environment, FixtureId, PaceMode, RunVariant};
use domain::error::{ApiError, ErrorCode};
use domain::ids::RunId;
use domain::time::SystemClock;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use std::path::PathBuf;
use storage::admission::{self, ApproveInput, LiveGate};
use storage::decisions::{self, PrincipalCtx, SubmitContext};
use storage::plan_options::{self, PlanOverride};
use storage::research::{self, ResearchData, StartRunInput};
use storage::testkit::{role_pool, second_tenant, seeded, SeededTenant};
use storage::{tx, StorageError};

fn repo(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

struct Desk {
    owner: PgPool,
    api: PgPool,
    t: SeededTenant,
}

const AMENDMENTS: &str = "SELECT count(*) FROM desk.decision_amendment";

async fn desk(owner: PgPool) -> Desk {
    let t = seeded(&owner).await;
    desk_for(owner, t).await
}

async fn desk_for(owner: PgPool, t: SeededTenant) -> Desk {
    // A @5 mandate revision, as an edit through the API makes once the label maps to @5.
    sqlx::query(
        "INSERT INTO desk.mandate_version
         SELECT (jsonb_populate_record(v, jsonb_build_object('revision', 2,
                 'strategy_version_ids', ARRAY['event-continuation@5']))).*
           FROM desk.mandate_version v WHERE v.mandate_id = $1 AND v.revision = 1",
    )
    .bind(t.ids.mandate.as_uuid())
    .execute(&owner)
    .await
    .unwrap();
    sqlx::query("UPDATE desk.mandate SET active_revision = 2 WHERE mandate_id = $1")
        .bind(t.ids.mandate.as_uuid())
        .execute(&owner)
        .await
        .unwrap();
    let api = role_pool(&owner, "desk_api").await;
    Desk { owner, api, t }
}

fn refused<T: std::fmt::Debug>(r: Result<T, StorageError>) -> ApiError {
    match r {
        Err(e) => e.into(),
        Ok(v) => panic!("expected a refusal, got {v:?}"),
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

    async fn sql(&self, sql: &str) {
        sqlx::raw_sql(sql).execute(&self.owner).await.unwrap();
    }

    /// A seed-42 full-team `earnings-session-t2` run with its pending decision.
    async fn pending(&self, key: &str) -> (RunId, ApproveInput) {
        let out = research::start_run(
            &self.api,
            self.t.ids.tenant,
            &repo("fixtures"),
            &repo("strategies"),
            StartRunInput {
                mandate_id: self.t.ids.mandate,
                fixture: FixtureId::EarningsSessionT2,
                variant: RunVariant::FullTeam,
                pace_mode: PaceMode::Seed,
                trigger: "test".into(),
                seed: 42,
                idempotency_key: format!("run-{key}"),
                request_hash: "h".into(),
                evaluation: None,
            },
            &SystemClock,
        )
        .await
        .unwrap();
        let run = out.run_id;
        let data = ResearchData::load(
            &repo("fixtures"),
            &repo("strategies"),
            FixtureId::EarningsSessionT2,
        )
        .unwrap();
        let mut tr = tx::scoped_read(&self.api, self.t.ids.tenant).await.unwrap();
        let record = research::run_record(&mut tr, run).await.unwrap();
        let m = research::mandate_state(&mut tr, record.mandate_id, None, Some(run))
            .await
            .unwrap();
        drop(tr);
        let (screen, ranking, _) = data.rank(&m.policy);
        let assessment =
            research::assess(&data, &screen, &ranking, &m, RunVariant::FullTeam).unwrap();
        let (_, sizing) = assessment.sizing.unwrap();
        let manifest = data
            .manifest(&ranking.selected.as_ref().unwrap().input.strategy_version)
            .unwrap();
        let proposal = strategy::build_proposal(&strategy::BaselineContext {
            fx: &data.fx,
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
            expected_model_cost: data.expected_model_cost(RunVariant::FullTeam),
        })
        .unwrap();
        let out = decisions::submit_proposal(
            &self.api,
            self.t.ids.tenant,
            run,
            proposal,
            SubmitContext::default(),
            &SystemClock,
        )
        .await
        .unwrap();
        (
            run,
            ApproveInput {
                decision_id: out.decision_id,
                proposal_digest: out.proposal_digest,
                account_id: self.t.ids.paper_account,
                environment: Environment::Paper,
                expires_at: out.expires_at,
                idem_key: format!("approve-{key}"),
            },
        )
    }

    async fn options(&self, input: &ApproveInput) -> plan_options::PlanOptionsDto {
        let mut t = tx::scoped_read(&self.api, self.t.ids.tenant).await.unwrap();
        plan_options::get(&mut t, input.decision_id, chrono::Utc::now())
            .await
            .unwrap()
    }

    /// The override for a grid point, with its digest from plan options.
    async fn point(&self, input: &ApproveInput, stop: Decimal, t2: Decimal) -> PlanOverride {
        let options = self.options(input).await;
        let p = options
            .points
            .iter()
            .find(|p| p.terms.stop_trigger == stop && p.terms.target2 == Some(t2))
            .unwrap_or_else(|| panic!("no grid point {stop}/{t2}"));
        PlanOverride {
            stop_trigger: stop,
            target2: Some(t2),
            terms_digest: p.terms_digest.clone(),
        }
    }

    async fn approve(
        &self,
        input: &ApproveInput,
        plan: Option<PlanOverride>,
    ) -> Result<decisions::DispositionDto, StorageError> {
        admission::accept_with_plan(
            &self.api,
            &self.who(),
            input.clone(),
            LiveGate::off(),
            false,
            plan,
        )
        .await
    }
}

mod trading_plan_amendment {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn plan_options_grid_for_the_t2_decision(pool: PgPool) {
        let d = desk(pool).await;
        let (_, input) = d.pending("grid").await;
        let o = d.options(&input).await;
        assert!(o.editable, "{:?}", o.not_editable_reason);
        assert_eq!(o.quantity, 40);
        assert_eq!(
            (o.bounds.stop.min, o.bounds.stop.max, o.bounds.stop.step),
            (dec!(49.35), dec!(49.95), dec!(0.05))
        );
        let t2 = o.bounds.target2.expect("a Target 2");
        assert_eq!((t2.min, t2.max), (dec!(50.90), dec!(51.25)));
        assert_eq!(o.points.len(), 13 * 8);
        let crew = &o.crew.terms;
        assert!(crew.is_crew);
        assert_eq!(crew.planned_loss, dec!(24.80));
        assert_eq!(crew.reward_target2, Some(dec!(16.05)));
        assert_eq!(crew.reward_total, dec!(34.05));
        assert_eq!(crew.risk_reward_label, "1.4 to 1");
        eprintln!("crew terms_digest={}", o.crew.terms_digest);
        // A point the person sees and the same point T1 recomputes carry one digest.
        assert!(o
            .points
            .iter()
            .any(|p| p.terms_digest == o.crew.terms_digest));
    }

    /// The accept path: exactly one amendment, the original digest reserved, the decision expiry
    /// unchanged, `approval.granted` carrying the amendment; the episode and the broker stop take
    /// the amended levels.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn admission_an_override_is_stored_once_on_accept(pool: PgPool) {
        let d = desk(pool).await;
        let (_, input) = d.pending("accept").await;
        let plan = d.point(&input, dec!(49.60), dec!(51.00)).await;
        d.approve(&input, Some(plan.clone())).await.unwrap();
        assert_eq!(d.count(AMENDMENTS).await, 1);
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        let dto = decisions::get_decision(&mut t, input.decision_id)
            .await
            .unwrap();
        drop(t);
        assert_eq!(dto.expires_at, input.expires_at);
        assert_eq!(dto.proposal_digest, input.proposal_digest);
        assert_eq!(
            dto.proposal.stop_trigger,
            dec!(49.50),
            "the proposal is untouched"
        );
        let a = dto.amendment.expect("an amendment");
        assert_eq!(
            (a.stop_trigger, a.target2),
            (dec!(49.60), Some(dec!(51.00)))
        );
        assert_eq!(a.planned_loss, dec!(20.80));
        assert_eq!(a.terms_digest, plan.terms_digest);
        assert_eq!(dto.effective.unwrap().stop_trigger, dec!(49.60));
        assert_eq!(dto.review.stop_trigger, dec!(49.60));
        assert_eq!(
            d.count(&format!(
                "SELECT count(*) FROM desk.approval WHERE proposal_digest = '{}'",
                input.proposal_digest
            ))
            .await,
            1
        );
        let payload: serde_json::Value = sqlx::query_scalar(
            "SELECT payload FROM desk.trace_event WHERE event_type = 'approval.granted'",
        )
        .fetch_one(&d.owner)
        .await
        .unwrap();
        assert_eq!(payload["amendment"]["stop_trigger"], "49.60");
        assert_eq!(payload["amendment"]["crew_stop"], "49.50");
        assert_eq!(payload["amendment"]["target2"], "51.00");
        assert_eq!(payload["amendment"]["crew_target2"], "51.10");
        // A replay with the same key and body is the prior disposition, and adds nothing.
        assert!(d.approve(&input, Some(plan)).await.unwrap().replayed);
        assert_eq!(d.count(AMENDMENTS).await, 1);

        // The first entry fill pins the effective policy; the broker stop is the amended stop.
        let client: String = sqlx::query_scalar(
            "UPDATE desk.order_intent SET state = 'acknowledged', broker_order_id = 'B-1'
              WHERE kind = 'entry' RETURNING client_order_id",
        )
        .fetch_one(&d.owner)
        .await
        .unwrap();
        let worker = role_pool(&d.owner, "desk_worker").await;
        storage::booking::book_execution(
            &worker,
            d.t.ids.tenant,
            d.t.ids.paper_account,
            Environment::Paper,
            &brokers::BrokerFill {
                execution_id: "E1".into(),
                client_order_id: Some(client),
                side: execution::Side::Buy,
                qty: 16,
                price: dec!(50.00),
                fee: dec!(0.10),
                venue_time: "2026-11-20T15:12:00Z".parse().unwrap(),
                raw_digest: "sha256:raw".into(),
                symbol: None,
            },
            None,
        )
        .await
        .unwrap();
        let policy: serde_json::Value =
            sqlx::query_scalar("SELECT exit_policy FROM desk.position_episode")
                .fetch_one(&d.owner)
                .await
                .unwrap();
        assert_eq!(policy["protective_stop"]["trigger"], "49.60");
        assert_eq!(policy["final_target"]["trigger_close_gte"], "51.00");
        let run: uuid::Uuid = sqlx::query_scalar("SELECT run_id FROM desk.position_episode")
            .fetch_one(&d.owner)
            .await
            .unwrap();
        storage::positions::supervise(&worker, d.t.ids.tenant, RunId::from_uuid(run), None)
            .await
            .unwrap();
        let stop: Decimal = sqlx::query_scalar(
            "SELECT stop_usd FROM desk.order_intent WHERE kind = 'protective'
              ORDER BY created_at DESC LIMIT 1",
        )
        .fetch_one(&d.owner)
        .await
        .unwrap();
        assert_eq!(stop, dec!(49.60));
    }

    /// Ruling §6.1: every refusal leaves zero amendment rows.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn admission_a_refused_override_leaves_no_amendment(pool: PgPool) {
        let d = desk(pool).await;
        let (_, input) = d.pending("refusals").await;
        let good = d.point(&input, dec!(49.60), dec!(51.00)).await;

        // Live with the operator flag off: LIVE_DISABLED (step 3).
        let live = ApproveInput {
            environment: Environment::Live,
            ..input.clone()
        };
        let e = refused(
            admission::accept_with_plan(
                &d.api,
                &d.who(),
                live,
                LiveGate::off(),
                true,
                Some(good.clone()),
            )
            .await,
        );
        assert_eq!(e.code, ErrorCode::LiveDisabled);
        assert_eq!(d.count(AMENDMENTS).await, 0);

        // Off the grid (step 9): 422 on the field, no clamping.
        let off = PlanOverride {
            stop_trigger: dec!(49.57),
            ..good.clone()
        };
        let e = refused(d.approve(&input, Some(off)).await);
        assert_eq!(e.code, ErrorCode::Validation);
        assert_eq!(e.violations[0].field, "plan_override.stop_trigger");
        let beyond = PlanOverride {
            target2: Some(dec!(51.30)),
            ..good.clone()
        };
        let e = refused(d.approve(&input, Some(beyond)).await);
        assert_eq!(e.violations[0].field, "plan_override.target2");
        assert_eq!(d.count(AMENDMENTS).await, 0);

        // A stale terms digest (step 11): PRECONDITION_FAILED with the fresh point.
        let stale = PlanOverride {
            terms_digest: "sha256:stale".into(),
            ..good.clone()
        };
        let e = refused(d.approve(&input, Some(stale)).await);
        assert_eq!(e.code, ErrorCode::PreconditionFailed);
        assert_eq!(
            e.current.as_ref().unwrap()["terms_digest"],
            good.terms_digest.as_str()
        );
        assert_eq!(d.count(AMENDMENTS).await, 0);

        // A blocking loss issue (step 12): 40 x (50.05 - 49.40 + 0.07) = 28.80 > the 25.00 limit.
        let wide = d.point(&input, dec!(49.40), dec!(51.10)).await;
        let e = refused(d.approve(&input, Some(wide)).await);
        assert_eq!(e.code, ErrorCode::PolicyRejected);
        assert_eq!(e.gate, Some(domain::enums::GateCode::LossLimit));
        assert!(!e.violations.is_empty());
        assert_eq!(d.count(AMENDMENTS).await, 0);

        // Expired on the run clock (step 7): EXPIRED, committed, still no amendment.
        d.sql("UPDATE desk.run_clock SET bar = 12").await;
        let e = refused(d.approve(&input, Some(good)).await);
        assert_eq!(e.code, ErrorCode::Expired);
        assert_eq!(d.count(AMENDMENTS).await, 0);
        assert_eq!(d.count("SELECT count(*) FROM desk.order_intent").await, 0);
    }

    /// The idempotency hash includes the override: the same key with another point conflicts.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn admission_the_same_key_with_another_override_conflicts(pool: PgPool) {
        let d = desk(pool).await;
        let (_, input) = d.pending("idem").await;
        let a = d.point(&input, dec!(49.60), dec!(51.00)).await;
        let b = d.point(&input, dec!(49.65), dec!(51.00)).await;
        d.approve(&input, Some(a)).await.unwrap();
        let e = refused(d.approve(&input, Some(b)).await);
        assert_eq!(e.code, ErrorCode::IdempotencyConflict);
        assert_eq!(d.count(AMENDMENTS).await, 1);
    }

    /// A point equal to the crew point is no override: approved, no amendment row.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn admission_the_crew_point_is_no_amendment(pool: PgPool) {
        let d = desk(pool).await;
        let (_, input) = d.pending("crew").await;
        let crew = d.point(&input, dec!(49.50), dec!(51.10)).await;
        d.approve(&input, Some(crew)).await.unwrap();
        assert_eq!(d.count(AMENDMENTS).await, 0);
    }

    /// RLS: the research role cannot read amendments.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn admission_amendments_are_not_readable_by_research(pool: PgPool) {
        let d = desk(pool).await;
        let research = role_pool(&d.owner, "desk_research").await;
        let denied = sqlx::query("SELECT 1 FROM desk.decision_amendment")
            .execute(&research)
            .await;
        assert!(denied.is_err());
        // Append-only (review item 5): desk_api cannot UPDATE or DELETE; desk_worker can neither
        // INSERT nor UPDATE. Each statement runs in the tenant scope on a real row.
        let (_, input) = d.pending("grants").await;
        let plan = d.point(&input, dec!(49.60), dec!(51.00)).await;
        d.approve(&input, Some(plan)).await.unwrap();
        let worker = role_pool(&d.owner, "desk_worker").await;
        let insert = format!(
            "INSERT INTO desk.decision_amendment (tenant_id, decision_id, crew_stop, stop_trigger,
               crew_target2, target2, stress_exit_price, planned_loss, stress_loss, terms_digest,
               actor_user_id, created_at)
             SELECT tenant_id, decision_id, 1, 1, NULL, NULL, 1, 1, 1, 'sha256:x', '{}', now()
               FROM desk.decision WHERE decision_id <> '{}' LIMIT 1",
            d.t.ids.user, input.decision_id
        );
        for (pool, sql) in [
            (
                &d.api,
                "UPDATE desk.decision_amendment SET stop_trigger = 49.65".to_string(),
            ),
            (&d.api, "DELETE FROM desk.decision_amendment".to_string()),
            (&worker, insert),
            (
                &worker,
                "UPDATE desk.decision_amendment SET stop_trigger = 49.65".to_string(),
            ),
        ] {
            let mut t = tx::scoped(pool, d.t.ids.tenant).await.unwrap();
            let r = sqlx::raw_sql(&sql).execute(&mut *t).await;
            assert!(r.is_err(), "{sql} must be refused");
        }
        assert_eq!(d.count(AMENDMENTS).await, 1);
        assert_eq!(
            d.count("SELECT count(*) FROM desk.decision_amendment WHERE stop_trigger = 49.60")
                .await,
            1
        );
    }

    /// Ruling §6.2 (storage harness): two seed-42 `earnings-session-t2` runs approved with the same
    /// override (49.60 / 51.00) give the same economic terms: amendment, reservation, episode policy
    /// and broker stop. (The economic digest itself is `deskctl::api::economic_digest`, A4's.)
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn admission_the_same_override_replays_identically(pool: PgPool) {
        let a = desk(pool.clone()).await;
        let other = second_tenant(&pool).await;
        let b = desk_for(pool, other).await;
        let mut seen = Vec::new();
        for d in [&a, &b] {
            let (_, input) = d.pending("replay-42").await;
            let plan = d.point(&input, dec!(49.60), dec!(51.00)).await;
            d.approve(&input, Some(plan)).await.unwrap();
            let terms: (String, String, String, String, String) = sqlx::query_as(
                "SELECT a.stop_trigger::text || '/' || a.target2::text,
                        a.planned_loss::text || '/' || a.stress_loss::text || '/' || a.stress_exit_price::text,
                        a.crew_stop::text || '/' || a.crew_target2::text,
                        i.quantity::text || '@' || i.limit_usd::text,
                        d.proposal->'exit_policy'->>'final_target'
                   FROM desk.decision_amendment a
                   JOIN desk.decision d USING (tenant_id, decision_id)
                   JOIN desk.order_intent i ON i.tenant_id = d.tenant_id AND i.decision_id = d.decision_id
                  WHERE a.tenant_id = $1",
            )
            .bind(d.t.ids.tenant.as_uuid())
            .fetch_one(&d.owner)
            .await
            .unwrap();
            seen.push(terms);
        }
        assert_eq!(seen[0], seen[1]);
        assert_eq!(seen[0].0, "49.60/51.00");
    }
}

mod research_plan_amendment_room {
    use super::*;
    use domain::events::{EventType, TapeDisplay};
    use serde_json::{json, Value};
    use storage::runs_read;
    use storage::trace::{self, NewEvent};

    async fn snapshot(d: &Desk, run: RunId) -> Value {
        let fx = market::load_by_id(&repo("fixtures"), FixtureId::EarningsSessionT2).unwrap();
        let mut t = tx::scoped_snapshot(&d.api, d.t.ids.tenant).await.unwrap();
        let dto = runs_read::get(&mut t, run, Environment::Paper)
            .await
            .unwrap();
        let snap = runs_read::snapshot(&mut t, dto, &fx, chrono::Utc::now())
            .await
            .unwrap();
        t.commit().await.unwrap();
        serde_json::to_value(snap).unwrap()
    }

    /// The Room follows the effective terms after an amended approval: the target2 level, the plan
    /// text, the "You changed the plan" row; `hit_bar` is set on target2 only, at the triggering
    /// close's bar.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn room_shows_the_amended_plan_and_the_target_2_hit(pool: PgPool) {
        let d = desk(pool).await;
        let (run, input) = d.pending("room").await;
        let plan = d.point(&input, dec!(49.60), dec!(51.00)).await;
        d.approve(&input, Some(plan)).await.unwrap();
        let snap = snapshot(&d, run).await;
        let levels = snap["plan"]["levels"].as_array().unwrap();
        assert_eq!(
            levels[0],
            json!({"kind": "target2", "price": "51.00", "qty": 15, "pnl": "14.55",
                   "from_bar": 10, "hit_bar": null})
        );
        assert!(levels[1..].iter().all(|l| l.get("hit_bar").is_none()));
        assert_eq!(
            snap["plan"]["revisions"][0]["text"],
            "Plan v1: buy up to 40 shares at a $50.05 limit. Stop $49.60. Sell 25 at $50.75 and \
             the rest at $51.00, or exit the rest on a close at or below $50.60 after that sale. \
             Out by 10:23 ET."
        );
        let rows: Vec<(String, String)> = snap["transcript"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["role"] == -2)
            .map(|r| {
                (
                    r["title"].as_str().unwrap().into(),
                    r["detail"].as_str().unwrap().into(),
                )
            })
            .collect();
        assert_eq!(
            rows,
            vec![
                (
                    "You approved".to_string(),
                    "The paper order was released to the gateway.".to_string()
                ),
                (
                    "You changed the plan".to_string(),
                    "Stop $49.50 → $49.60. Target 2 $51.10 → $51.00. Planned loss $20.80."
                        .to_string()
                ),
            ]
        );
        // The supervisor's final-target exit at the bar-21 close marks the level.
        let worker = role_pool(&d.owner, "desk_worker").await;
        let mut t = tx::scoped(&worker, d.t.ids.tenant).await.unwrap();
        trace::append(
            &mut t,
            d.t.ids.tenant,
            NewEvent {
                run_id: run,
                account_id: d.t.ids.paper_account,
                environment: Environment::Paper,
                decision_id: None,
                event_type: EventType::ExitTriggered,
                producer: "account.supervisor".into(),
                producer_key: "exit.final_target:test".into(),
                occurred_at: "2026-11-20T15:21:30Z".parse().unwrap(),
                parent_event_ids: vec![],
                causation_id: None,
                strategy_version: None,
                evidence_refs: vec![],
                summary: "Exit rule final_target submitted a sell for 15 shares.".into(),
                payload: json!({"rule": "final_target", "quantity": 15}),
                display: Some(TapeDisplay {
                    bar: 21,
                    role: 7,
                    kind: "Decision".parse().unwrap(),
                    title: "Target 2 reached".into(),
                    detail:
                        "The close of $51.14 reached $51.00. Selling the last 15 shares at market."
                            .into(),
                    qty: 0,
                    price: Decimal::ZERO,
                }),
                tape: true,
            },
        )
        .await
        .unwrap();
        t.commit().await.unwrap();
        d.sql("UPDATE desk.run_clock SET bar = 21").await;
        let snap = snapshot(&d, run).await;
        let t2 = snap["plan"]["levels"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["kind"] == "target2")
            .cloned()
            .unwrap();
        assert_eq!(t2["hit_bar"], 21);
        assert!(snap["handoffs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["from"] == 7 && h["to"] == -1 && h["label"] == "Sell the rest at target 2"));
    }
}

mod platform_attention_read_model {
    use super::*;
    use serde_json::json;

    async fn attention(d: &Desk) -> serde_json::Value {
        let mut t = tx::scoped_snapshot(&d.api, d.t.ids.tenant).await.unwrap();
        let a = storage::attention::get(&mut t, d.t.ids.paper_account)
            .await
            .unwrap();
        serde_json::to_value(a).unwrap()
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn attention_lists_decisions_then_pauses_in_order(pool: PgPool) {
        let d = desk(pool).await;
        let (run, input) = d.pending("attention").await;
        let a = attention(&d).await;
        assert_eq!(a["environment"], "paper");
        assert_eq!(a["items"].as_array().unwrap().len(), 1, "{a}");
        let item = &a["items"][0];
        assert_eq!(item["kind"], "decision");
        assert_eq!(item["run_id"], json!(run));
        assert_eq!(item["decision_id"], json!(input.decision_id));
        assert_eq!(item["symbol"], "KITE");
        assert_eq!(item["environment"], "paper");
        assert!(a["watermark"].as_i64().unwrap() > 0);
        d.sql(&format!(
            "UPDATE desk.account SET paused = true WHERE account_id = '{}';
             UPDATE desk.mandate SET paused = true WHERE mandate_id = '{}';",
            d.t.ids.paper_account, d.t.ids.mandate
        ))
        .await;
        let a = attention(&d).await;
        let kinds: Vec<&str> = a["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["decision", "entries_paused", "mandate_paused"]);
        assert_eq!(a["items"][2]["mandate_name"], "Event-driven equities");
    }
}

mod research_evidence_read_model {
    use super::*;

    async fn evidence(d: &Desk, run: RunId, bar: Option<u32>) -> serde_json::Value {
        let mut t = tx::scoped_snapshot(&d.api, d.t.ids.tenant).await.unwrap();
        let e = storage::run_evidence::get(&mut t, run, bar, chrono::Utc::now())
            .await
            .unwrap();
        serde_json::to_value(e).unwrap()
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn evidence_shows_pinned_news_only_with_stable_numbers(pool: PgPool) {
        let d = desk(pool).await;
        let (run, _) = d.pending("evidence").await;
        let e = evidence(&d, run, Some(23)).await;
        assert_eq!(e["run_source"], "fixture");
        assert_eq!(e["independent_events"], 1);
        let cards = e["cards"].as_array().unwrap();
        let refs: Vec<&str> = cards
            .iter()
            .filter(|c| c["type"] == "News")
            .map(|c| c["ref"].as_str().unwrap())
            .collect();
        let mut sorted = refs.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, ["E-14@1", "E-14S1@1", "E-14S2@1", "E-90@1"]);
        assert!(
            !refs.contains(&"E-14@2"),
            "a correction after the snapshot is never shown"
        );
        let card = |r: &str| cards.iter().find(|c| c["ref"] == r).unwrap().clone();
        assert_eq!(card("E-90@1")["untrusted"], true);
        assert_eq!(card("E-90@1")["verification"], "commentary");
        assert_eq!(card("E-14@1")["verification"], "synthetic_issuer_release");
        assert_eq!(card("E-14@1")["source_label"], "Synthetic Issuer Wire");
        assert_eq!(card("E-14S1@1")["syndicated_of"], "KITE-PR-2026-11-20");
        assert_eq!(card("E-14@1")["seen_at_label"], "10:09:41");
        for c in cards {
            let text = c.to_string().to_lowercase();
            assert!(!text.contains("primary source") && !text.contains("issuer-confirmed"));
        }
        // An earlier bar shows fewer cards; a card keeps its number.
        let early = evidence(&d, run, Some(9)).await;
        for c in early["cards"].as_array().unwrap() {
            assert_eq!(card(c["ref"].as_str().unwrap())["number"], c["number"]);
            assert!(c["bar"].as_u64().unwrap() <= 9);
        }
    }

    /// The strategies list shows the newest version per label (rulings §13); by id, any version.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn research_strategies_list_newest_version_per_label(pool: PgPool) {
        let d = desk(pool).await;
        let mut t = tx::scoped_read(&d.api, d.t.ids.tenant).await.unwrap();
        let ids: Vec<String> = research::strategy_versions(&mut t, None)
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.strategy_version_id)
            .collect();
        assert_eq!(
            ids,
            [
                "event-continuation@5",
                "range-breakout@2",
                "trend-following@4"
            ]
        );
        let at3 = research::strategy_versions(&mut t, Some("event-continuation@3"))
            .await
            .unwrap();
        assert_eq!(at3.len(), 1);
    }
}

/// Review item 2: an override with the operator flag ON, refused later in T1, leaves no
/// amendment and no order. (Case (a): a fixture run is refused by `check_entry`. An @5 decision
/// can only come from a fixture run, so `check_entry` refuses it before `check_strategy`.)
mod admission_live_override {
    use super::*;
    use chrono::{DateTime, Utc};
    use domain::live::{ExpiryChoice, LiveAuthority, LiveLimits};
    use storage::live_access::{self, BrokerInput, BrokerReading, LiveBroker};

    fn at() -> DateTime<Utc> {
        "2036-12-01T15:00:00Z".parse().unwrap()
    }

    async fn all_live_steps(d: &Desk) {
        let (api, tenant, user) = (&d.api, d.t.ids.tenant, d.t.ids.user);
        live_access::save_broker(
            api,
            tenant,
            user,
            BrokerInput {
                broker: LiveBroker::Alpaca,
                alias: "Main".into(),
                credential_ref: "vault:live-key".into(),
            },
            true,
            at(),
        )
        .await
        .unwrap();
        let (account, mandate) = (d.t.ids.paper_account, d.t.ids.mandate);
        d.sql(&format!(
            "INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
               idempotency_key, request_hash, created_at)
             VALUES ('{tenant}', '00000000-0000-4000-8000-0000000000a1', 'R-3001', '{account}',
               'paper', '{mandate}', 1, 'full_team', 'earnings-session', 'test', 'Closed', '[]',
               'proof-run', 'h', now());
             INSERT INTO desk.receipt_revision (tenant_id, run_id, revision, trade_id, status, body,
               journal_watermark, usage_watermark)
             VALUES ('{tenant}', '00000000-0000-4000-8000-0000000000a1', 1, gen_random_uuid(),
               'final', '{{\"net_contribution\":\"26.40\",\"open_quantity\":0,
                          \"reconciled_at\":\"2026-11-20T16:00:00Z\"}}', 'j', 'u');"
        ))
        .await;
        live_access::save_limits(
            api,
            tenant,
            user,
            LiveLimits {
                capital: dec!(2050),
                planned_loss: dec!(25),
                stress_limit: dec!(55),
                daily_loss: dec!(100),
            },
            true,
            at(),
        )
        .await
        .unwrap();
        live_access::save_authority(
            api,
            tenant,
            user,
            LiveAuthority::Review,
            ExpiryChoice::Session,
            true,
            at(),
        )
        .await
        .unwrap();
        live_access::unlock(
            api,
            tenant,
            user,
            "GO LIVE",
            BrokerReading {
                broker_account_ref: "LIVE-1".into(),
                cash: dec!(5000),
                positions: Vec::new(),
            },
            true,
            at(),
        )
        .await
        .unwrap();
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn admission_live_override_on_a_fixture_run_leaves_nothing(pool: PgPool) {
        let d = desk(pool).await;
        let (run, input) = d.pending("live-fixture").await;
        let plan = d.point(&input, dec!(49.60), dec!(51.00)).await;
        let live = d.t.ids.live_account;
        d.sql(&format!(
            "UPDATE desk.workflow_run SET account_id = '{live}', environment = 'live'
              WHERE run_id = '{run}';
             UPDATE desk.decision SET account_id = '{live}', environment = 'live'
              WHERE decision_id = '{}';",
            input.decision_id
        ))
        .await;
        all_live_steps(&d).await;
        let input = ApproveInput {
            account_id: live,
            environment: Environment::Live,
            ..input
        };
        let e = refused(
            admission::accept_with_plan(
                &d.api,
                &d.who(),
                input,
                LiveGate {
                    operator_enabled: true,
                    now: at(),
                },
                true,
                Some(plan),
            )
            .await,
        );
        assert_eq!(e.code, ErrorCode::LiveDisabled);
        assert_eq!(e.message, "Live entries need a real market-data run.");
        assert_eq!(d.count(AMENDMENTS).await, 0);
        assert_eq!(d.count("SELECT count(*) FROM desk.order_intent").await, 0);
    }
}

mod admission_second_approval {
    use super::*;

    /// Review item 6: after an amended approval, a new key with other plan terms is 409 CONFLICT,
    /// not a replay; the same terms under a new key replay.
    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn admission_a_second_approval_with_other_terms_conflicts(pool: PgPool) {
        let d = desk(pool).await;
        let (_, input) = d.pending("second").await;
        let a = d.point(&input, dec!(49.60), dec!(51.00)).await;
        let b = d.point(&input, dec!(49.65), dec!(51.00)).await;
        d.approve(&input, Some(a.clone())).await.unwrap();
        let other_key = ApproveInput {
            idem_key: "approve-second-tab".into(),
            ..input.clone()
        };
        let e = refused(d.approve(&other_key, Some(b)).await);
        assert_eq!(e.code, ErrorCode::Conflict);
        let crew = PlanOverride {
            stop_trigger: dec!(49.50),
            target2: Some(dec!(51.10)),
            terms_digest: "sha256:any".into(),
        };
        let e = refused(d.approve(&other_key, Some(crew)).await);
        assert_eq!(e.code, ErrorCode::Conflict);
        assert!(d.approve(&other_key, Some(a)).await.unwrap().replayed);
        // Crew terms (no override) after an amended approval are other plan terms: 409, no replay.
        let e = refused(d.approve(&other_key, None).await);
        assert_eq!(e.code, ErrorCode::Conflict);
        assert_eq!(
            e.message,
            "The decision was already approved with other plan terms."
        );
        assert_eq!(d.count(AMENDMENTS).await, 1);
    }
}
