//! BE-ROOM (B5): the Agent Room projection of the earnings fixture, at bars 10, 12, 20 and 23.
//! The run goes through the real T2/T3 storage paths (dispatch, booking, supervision); research
//! tape events are appended as the research worker appends them. Snapshots are read as `desk_api`.
#[path = "b1/support.rs"]
mod support;

use brokers::{BrokerFill, CommandOutcome};
use domain::enums::{Environment, RoleKey};
use domain::events::{EventType, TapeDisplay};
use domain::fixture::SessionFixture;
use execution::Side;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::path::PathBuf;
use storage::testkit::role_pool;
use storage::trace::{self, NewEvent};
use storage::{runs_read, tx};
use support::*;
use uuid::Uuid;

fn repo(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

fn json_file(path: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(repo(path)).unwrap()).unwrap()
}

fn fixture() -> SessionFixture {
    SessionFixture::from_json_str(
        &std::fs::read_to_string(repo("fixtures/earnings-session/session.json")).unwrap(),
    )
    .unwrap()
}

struct Scene {
    w: World,
    api: PgPool,
    run: Run,
    epoch: i64,
    fx: SessionFixture,
    raw: Value,
}

impl Scene {
    async fn sql(&self, sql: &str) {
        sqlx::query(sql)
            .bind(self.run.id.as_uuid())
            .execute(&self.w.owner)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }

    async fn at_bar(&self, bar: u32, status: &str) {
        self.sql(&format!(
            "UPDATE desk.run_clock SET bar = {bar}, terminal = {} WHERE run_id = $1",
            status == "Closed"
        ))
        .await;
        self.sql(&format!(
            "UPDATE desk.workflow_run SET status = '{status}' WHERE run_id = $1"
        ))
        .await;
    }

    async fn append(&self, ev: NewEvent) {
        let mut t = tx::scoped(&self.w.pool, self.w.tenant()).await.unwrap();
        trace::append(&mut t, self.w.tenant(), ev).await.unwrap();
        t.commit().await.unwrap();
    }

    fn event(&self, event_type: EventType, producer: &str, key: &str, bar: u32) -> NewEvent {
        NewEvent {
            run_id: self.run.id,
            account_id: self.w.account(),
            environment: Environment::Paper,
            decision_id: None,
            event_type,
            producer: producer.into(),
            producer_key: key.into(),
            occurred_at: at(bar),
            parent_event_ids: vec![],
            causation_id: None,
            strategy_version: None,
            evidence_refs: vec![],
            summary: key.into(),
            payload: json!({}),
            display: None,
            tape: false,
        }
    }

    /// A research role's tape event and its final fixture usage, as `appendRoleEvent` stores it.
    async fn research(&self, role: RoleKey) {
        let out = &self.raw["fixture_provider_outputs"][role.key()];
        let d = &out["display"];
        let attempt = Uuid::new_v4();
        let reservation = Uuid::new_v4();
        let tenant = self.w.tenant().as_uuid();
        let meta = &self.raw["roles"][role.index() as usize];
        sqlx::query(
            "INSERT INTO desk.usage_reservation (tenant_id, reservation_id, run_id, role,
               logical_invocation, max_cost_usd, state) VALUES ($1,$2,$3,$4,$4,0.40,'settled')",
        )
        .bind(tenant)
        .bind(reservation)
        .bind(self.run.id.as_uuid())
        .bind(role.key())
        .execute(&self.w.owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO desk.usage_attempt (tenant_id, attempt_id, run_id, reservation_id, role,
               logical_invocation, attempt_no, provider_type, route, requested_model, profile_id,
               profile_revision, prompt_digest, requested_at, finality, uncached_input_tokens,
               output_tokens, reported_cost_usd, is_fixture)
             VALUES ($1,$2,$3,$4,$5,$5,1,'openai','fixture','m','p',1,'d',now(),'final',$6,$7,
               $8::numeric,true)",
        )
        .bind(tenant)
        .bind(attempt)
        .bind(self.run.id.as_uuid())
        .bind(reservation)
        .bind(role.key())
        .bind(meta["input_tokens"].as_i64().unwrap())
        .bind(meta["output_tokens"].as_i64().unwrap())
        .bind(meta["cost"].as_str().unwrap())
        .execute(&self.w.owner)
        .await
        .unwrap();
        let bar = d["bar"].as_u64().unwrap() as u32;
        let mut ev = self.event(
            role.event_type(),
            &format!("research.{}", role.key()),
            role.key(),
            bar,
        );
        // `appendRoleEvent` stores the role output's summary as the envelope summary.
        ev.summary = out["summary"].as_str().unwrap().into();
        ev.payload = json!({
            "role": role.key(), "node_id": role.key(), "output": out["output"],
            "usage_attempt_ids": [attempt.to_string()],
        });
        ev.display = Some(TapeDisplay {
            bar,
            role: role.index(),
            kind: d["kind"].as_str().unwrap().parse().unwrap(),
            title: d["title"].as_str().unwrap().into(),
            detail: d["detail"].as_str().unwrap().into(),
            qty: 0,
            price: "0".parse().unwrap(),
        });
        ev.tape = true;
        self.append(ev).await;
    }

    async fn snapshot(&self) -> Value {
        let mut t = tx::scoped_snapshot(&self.api, self.w.tenant())
            .await
            .unwrap();
        let run = runs_read::get(&mut t, self.run.id, Environment::Paper)
            .await
            .unwrap();
        let snap = runs_read::snapshot(&mut t, run, &self.fx, at(0))
            .await
            .unwrap();
        t.commit().await.unwrap();
        serde_json::to_value(snap).unwrap()
    }

    async fn claim(&self) -> Option<storage::dispatch::ClaimedIntent> {
        storage::dispatch::claim_next(
            &self.w.pool,
            self.w.tenant(),
            self.w.account(),
            "w1",
            self.epoch,
        )
        .await
        .unwrap()
    }

    async fn send_all(&self) {
        let mut n = 0;
        while let Some(c) = self.claim().await {
            let outcome = CommandOutcome::Accepted {
                broker_order_id: format!("V-{}", c.intent_id),
                native_status: "accepted".into(),
                response_digest: "sha256:r".into(),
            };
            storage::dispatch::record_outcome(&self.w.pool, self.w.tenant(), &c, &outcome)
                .await
                .unwrap();
            n += 1;
            assert!(n < 10);
        }
    }

    async fn supervise(&self, bar: u32) {
        storage::positions::supervise(&self.w.pool, self.w.tenant(), self.run.id, Some(bar))
            .await
            .unwrap();
        self.send_all().await;
    }

    async fn book(&self, kind: &str, id: &str, side: Side, qty: i64, price: &str, bar: u32) {
        let client = self
            .w
            .text(&format!(
                "SELECT client_order_id FROM desk.order_intent WHERE kind = '{kind}'
                  ORDER BY created_at DESC LIMIT 1"
            ))
            .await;
        let fill = BrokerFill {
            execution_id: id.into(),
            client_order_id: Some(client),
            side,
            qty,
            price: dec(price),
            fee: dec("0.10"),
            venue_time: at(bar),
            raw_digest: "sha256:raw".into(),
            symbol: None,
        };
        storage::booking::book_execution(
            &self.w.pool,
            self.w.tenant(),
            self.w.account(),
            World::ENV,
            &fill,
            None,
        )
        .await
        .unwrap();
    }
}

/// The earnings run up to the proposal at bar 10, awaiting your approval.
async fn scene(owner: PgPool) -> Scene {
    let w = world(owner).await;
    let epoch = storage::lease::acquire(&w.pool, w.tenant(), w.account(), World::ENV, "w1")
        .await
        .unwrap();
    let api = role_pool(&w.owner, "desk_api").await;
    let mut run = w.run(2001, 0, "").await;
    run.decision = Uuid::new_v4();
    let proposal = json_file("contracts/test-vectors/numeric.json")["canonical_digest"]
        ["proposal_case"]["input"]
        .clone();
    sqlx::query(
        "INSERT INTO desk.decision (tenant_id, decision_id, run_id, account_id, environment,
           mandate_id, mandate_revision, proposal, proposal_digest, authority, status, expires_at,
           created_at)
         SELECT tenant_id, $2, run_id, account_id, environment, mandate_id, mandate_revision, $3,
           'sha256:d', 'approval_required', 'pending_approval', $4, $5
           FROM desk.workflow_run WHERE run_id = $1",
    )
    .bind(run.id.as_uuid())
    .bind(run.decision)
    .bind(proposal)
    .bind(at(11))
    .bind(at(10))
    .execute(&w.owner)
    .await
    .unwrap();
    let s = Scene {
        w,
        api,
        run,
        epoch,
        fx: fixture(),
        raw: json_file("fixtures/earnings-session/session.json"),
    };
    for role in &RoleKey::ALL[..7] {
        s.research(*role).await;
    }
    let mut asked = s.event(
        EventType::ApprovalRequested,
        "account.admission",
        "asked",
        10,
    );
    asked.payload = json!({"decision_id": s.run.decision});
    s.append(asked).await;
    s.at_bar(10, "Review ready").await;
    s
}

/// You approve; the entry is acknowledged at bar 11 and 16 shares fill at bar 12.
async fn to_bar_12(s: &Scene) {
    let mut granted = s.event(
        EventType::ApprovalGranted,
        "account.admission",
        "granted",
        10,
    );
    granted.payload = json!({"decision_id": s.run.decision, "disposition": "approved"});
    s.append(granted).await;
    s.sql("UPDATE desk.decision SET status = 'approved' WHERE run_id = $1")
        .await;
    s.w.entry(&s.run).await;
    s.at_bar(11, "Accepted").await;
    s.send_all().await;
    s.at_bar(12, "Partial fill").await;
    s.book("entry", "E1", Side::Buy, 16, "50.00", 12).await;
    s.supervise(12).await;
}

/// The entry completes at 13, the monitor reviews at 15, the scale-out fires at 19 and fills at 20.
async fn to_bar_20(s: &Scene) {
    s.at_bar(13, "Open").await;
    s.book("entry", "E2", Side::Buy, 24, "50.05", 13).await;
    s.supervise(13).await;
    s.research(RoleKey::PositionMonitor).await;
    for bar in 14..=19 {
        s.at_bar(bar, "Open").await;
        s.supervise(bar).await;
    }
    s.at_bar(20, "Exiting").await;
    s.book("exit", "X1", Side::Sell, 25, "50.80", 20).await;
    s.supervise(20).await;
}

/// The trailing exit fires at 22 and fills at 23; the outcome review closes the run.
async fn to_bar_23(s: &Scene) {
    for bar in 21..=22 {
        s.at_bar(bar, "Exiting").await;
        s.supervise(bar).await;
    }
    s.at_bar(23, "Exiting").await;
    s.book("exit", "X2", Side::Sell, 15, "50.60", 23).await;
    s.research(RoleKey::OutcomeReviewer).await;
    s.at_bar(23, "Closed").await;
}

fn strs(v: &[&str]) -> Value {
    json!(v)
}

/// `[state per role 0..8]`.
fn crew(snap: &Value) -> Vec<String> {
    snap["crew"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["state"].as_str().unwrap().to_string())
        .collect()
}

fn lane(snap: &Value, role: i64) -> &Value {
    snap["lanes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["role"] == role)
        .unwrap()
}

fn transcript(snap: &Value) -> Vec<(u64, i64, String, String)> {
    snap["transcript"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["bar"].as_u64().unwrap(),
                r["role"].as_i64().unwrap(),
                r["kind"].as_str().unwrap().to_string(),
                r["title"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

/// The per-bar series agree with the snapshot's own totals, and nothing past the clock is known.
fn assert_consistent(snap: &Value) {
    let bar = snap["clock"]["bar"].as_u64().unwrap() as usize;
    if std::env::var_os("ROOM_DUMP").is_some() {
        let keys = [
            "crew",
            "lanes",
            "phases",
            "votes",
            "dissents",
            "plan",
            "quote",
            "market_pnl",
            "pnl_by_bar",
            "spend_by_bar",
            "transcript",
            "position",
        ];
        let room: serde_json::Map<String, Value> = keys
            .iter()
            .map(|k| (k.to_string(), snap[*k].clone()))
            .collect();
        eprintln!("ROOM bar {bar}: {}", Value::Object(room));
    }
    let pnl = snap["pnl_by_bar"].as_array().unwrap();
    let spend = snap["spend_by_bar"].as_array().unwrap();
    assert_eq!((pnl.len(), spend.len()), (24, 24));
    assert_eq!(pnl[bar], snap["market_pnl"]);
    assert_eq!(spend[bar], snap["spend"]["settled"]);
    assert!(pnl[bar + 1..].iter().all(Value::is_null));
    assert!(spend[bar + 1..].iter().all(Value::is_null));
    let quotes = snap["quote_by_bar"].as_array().unwrap();
    assert_eq!(quotes.len(), 24);
    assert_eq!(quotes[bar], snap["quote"]);
    assert_eq!(
        quotes[0],
        json!({"last": "49.62", "change": "-0.03", "change_pct": "-0.06"})
    );
    assert!(quotes[bar + 1..].iter().all(Value::is_null));
    let plans = snap["plan_by_bar"].as_array().unwrap();
    assert_eq!(plans.len(), 24);
    assert_eq!(plans[bar], snap["plan"]);
    assert!(plans[bar + 1..].iter().all(Value::is_null));
}

/// `expected` is a subset of `actual`: every key it names matches, arrays element by element.
fn assert_subset(actual: &Value, expected: &Value, path: &str) {
    match expected {
        Value::Object(want) => {
            for (k, v) in want {
                assert_subset(&actual[k.as_str()], v, &format!("{path}.{k}"));
            }
        }
        Value::Array(want) => {
            let got = actual
                .as_array()
                .unwrap_or_else(|| panic!("{path}: not an array: {actual}"));
            assert_eq!(got.len(), want.len(), "{path}: length");
            for (i, (a, e)) in got.iter().zip(want).enumerate() {
                assert_subset(a, e, &format!("{path}[{i}]"));
            }
        }
        _ => assert_eq!(actual, expected, "{path}"),
    }
}

/// The snapshot against `contracts/test-vectors/room.json` at its clock bar.
fn assert_room_vector(snap: &Value) {
    let vector = json_file("contracts/test-vectors/room.json");
    let bar = snap["clock"]["bar"].clone();
    let want = vector["snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["bar"] == bar)
        .unwrap_or_else(|| panic!("room.json has no bar {bar}"));
    let path = format!("room.json bar {bar}");
    assert_eq!(snap["run"]["status"], want["status"], "{path}.status");
    for (key, expected) in want.as_object().unwrap() {
        let got = match key.as_str() {
            "bar" | "status" => continue,
            "crew_partial" | "lanes_partial" => {
                let all = if key == "crew_partial" {
                    "crew"
                } else {
                    "lanes"
                };
                for e in expected.as_array().unwrap() {
                    let a = snap[all]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|a| a["role"] == e["role"])
                        .unwrap();
                    assert_subset(a, e, &format!("{path}.{key}"));
                }
                continue;
            }
            "lanes_partial_done_bar" => {
                for (role, done) in expected.as_object().unwrap() {
                    assert_eq!(
                        &lane(snap, role.parse().unwrap())["done_bar"],
                        done,
                        "{path}"
                    );
                }
                continue;
            }
            "plan_revision" => snap["plan"]["revision"].clone(),
            "plan_levels" => snap["plan"]["levels"].clone(),
            "plan_invalidations" => snap["plan"]["invalidations"].clone(),
            "plan_revision_bars" => json!(snap["plan"]["revisions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["bar"].clone())
                .collect::<Vec<_>>()),
            // room.json lists started and planned phases apart.
            "phases" | "phases_planned" => json!(snap["phases"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|p| p["started"] == (key == "phases"))
                .collect::<Vec<_>>()),
            "plan_by_bar_partial" => {
                for (k, want) in expected.as_object().unwrap() {
                    let k: usize = k.parse().unwrap();
                    assert_subset(&snap["plan_by_bar"][k], want, &format!("{path}.{key}[{k}]"));
                }
                continue;
            }
            other => snap[other].clone(),
        };
        assert_subset(&got, expected, &format!("{path}.{key}"));
    }
}

fn level(kind: &str, price: &str, qty: i64, pnl: Option<&str>, from_bar: u32) -> Value {
    json!({"kind": kind, "price": price, "qty": qty, "pnl": pnl, "from_bar": from_bar})
}

mod room {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn golden_bar_10_awaits_your_approval(owner: PgPool) {
        let s = scene(owner).await;
        let snap = s.snapshot().await;
        assert_consistent(&snap);
        assert_room_vector(&snap);
        assert_eq!(
            snap["phases"],
            json!([
                {"start_bar": 0, "end_bar": 8, "name": "Research", "started": true},
                {"start_bar": 8, "end_bar": null, "name": "Decide", "started": true},
                {"start_bar": 11, "end_bar": 14, "name": "Enter", "started": false},
                {"start_bar": 14, "end_bar": 23, "name": "Manage", "started": false},
                {"start_bar": 23, "end_bar": 24, "name": "Exit", "started": false},
            ])
        );
        assert_eq!(
            crew(&snap),
            ["idle", "done", "done", "done", "done", "idle", "think", "queued", "queued"]
        );
        assert_eq!(
            lane(&snap, 1),
            &json!({"role": 1, "name": "News analyst", "done_bar": 5,
                    "segs": [{"start_bar": 4, "end_bar": 5, "kind": "think"}]})
        );
        assert_eq!(
            lane(&snap, -2)["segs"],
            json!([{"start_bar": 10, "end_bar": null, "kind": "wait"}])
        );
        let stances: Vec<&str> = snap["votes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["stance"].as_str().unwrap())
            .collect();
        assert_eq!(
            stances,
            [
                "support", "support", "support", "support", "support", "dissent", "support",
                "standby", "standby"
            ]
        );
        assert_eq!(
            snap["dissents"],
            json!([{
                "role": 5, "severity": "Low", "bar": 9, "on_plan": "v1",
                "claim": "An adverse open could exit near $48.90.",
                "topic": "gap risk",
                "summary": "A stressed exit at $48.90 yields a modeled $46.60 loss within the $55 \
                            stress ceiling.",
                "answer": "Cash and planned-loss caps both bind at 40 shares."
            }])
        );
        // The strategy card's text: the fixture's "why" copy of the chosen and runner-up pairs.
        assert_eq!(
            snap["proposal_extras"],
            json!({
                "rationale": "A confirmed issuer release and executable spread cleared the strategy gates.",
                "runner_up_note": "Volume confirmed the breakout. A smaller conservative payoff places it second.",
                // Ennead_8: named from the manifests, with the runner-up's recorded reason.
                "chosen": {"name": "Event continuation v3", "strategy_version": "event-continuation@3",
                           "score_bp": "18.00"},
                "runner_up": {"name": "Range breakout v2", "symbol": "ORLN",
                              "strategy_version": "range-breakout@2", "score_bp": "6.00",
                              "note": "Volume confirmed the breakout. A smaller conservative payoff places it second."}
            })
        );
        assert_eq!(snap["plan"]["revision"], 1);
        assert_eq!(
            snap["plan"]["levels"],
            json!([
                level("target1", "50.75", 25, Some("18.00"), 10),
                level("entry", "50.05", 40, None, 10),
                level("stop", "49.50", 40, Some("-24.80"), 10),
            ])
        );
        assert_eq!(
            snap["plan"]["invalidations"],
            strs(&[
                "The price trades at or below the $49.50 stop",
                "It is still open at 10:23 ET"
            ])
        );
        assert_eq!(
            snap["quote"],
            json!({"last": "49.88", "change": "0.23", "change_pct": "0.46"})
        );
        assert_eq!(snap["market_pnl"], Value::Null);
        assert_eq!(snap["trade"], Value::Null);
        assert_eq!(
            snap["position_by_bar"][10],
            json!({"shares": 0, "avg_entry_price": null})
        );
        assert_eq!(snap["position_by_bar"][11], Value::Null);
        assert_eq!(snap["plan"]["time_limit_bar"], 23);
        let spend: Vec<Value> = snap["spend_by_bar"].as_array().unwrap()[..11].to_vec();
        assert_eq!(
            spend,
            strs(&[
                "0.00", "0.00", "0.04", "0.04", "0.16", "0.16", "0.22", "0.35", "0.40", "0.54",
                "0.60"
            ])
            .as_array()
            .unwrap()
            .clone()
        );
        let kinds: Vec<String> = transcript(&snap).into_iter().map(|r| r.2).collect();
        assert_eq!(
            kinds,
            ["Observe", "Observe", "Observe", "Observe", "Decision", "Dissent", "Plan", "Asked"]
        );
        assert_eq!(transcript(&snap)[7].1, 6);
        assert!(snap["position"].is_null());
        // Ennead_8 read models (A §4.5, §5.5).
        let seq_of = |role: &str| -> i64 {
            snap["events"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["producer"] == format!("research.{role}"))
                .unwrap()["seq"]
                .as_i64()
                .unwrap()
        };
        let mut expected: Vec<i64> = [
            "news_analyst",
            "technical_analyst",
            "quant_researcher",
            "strategy_selector",
        ]
        .iter()
        .map(|r| seq_of(r))
        .collect();
        expected.sort_unstable();
        assert_eq!(snap["rationale_seqs"], json!(expected));
        let thoughts = snap["thoughts"].as_array().unwrap();
        assert!(thoughts
            .iter()
            .all(|t| t["origin"] == "fixture" && t["untrusted"] == false));
        assert!(thoughts.iter().any(|t| t["role"] == 5 && t["text"]
            == "A stressed exit at $48.90 yields a modeled $46.60 loss within the $55 stress ceiling."));
        let handoffs = snap["handoffs"].as_array().unwrap();
        assert!(handoffs
            .iter()
            .any(|h| h["from"] == 6 && h["to"] == -2 && h["label"] == "Asks for your call"));
        assert!(handoffs
            .iter()
            .any(|h| h["from"] == 5 && h["to"] == 6 && h["tension"] == true));
        assert!(handoffs.iter().any(|h| h["from"] == 0 && h["to"] == 1));
        assert!(snap["risk_now"].is_null(), "flat before a fill");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn golden_bar_12_holds_a_partial_entry(owner: PgPool) {
        let s = scene(owner).await;
        to_bar_12(&s).await;
        let snap = s.snapshot().await;
        assert_consistent(&snap);
        assert_room_vector(&snap);
        assert_eq!(snap["market_pnl"], "-0.10");
        // A flatten now would cancel the 24 shares still working.
        let plan = storage::orders_read::preview_flatten(&s.api, s.w.tenant(), s.w.account(), None)
            .await
            .unwrap();
        let plan = serde_json::to_value(&plan).unwrap();
        assert_eq!(plan["market_session"], "synthetic");
        assert_eq!(plan["cancel_qty"], 24);
        // Same order as `cancels`, which the plan does not sort by kind.
        let mut leaves: Vec<(String, i64)> = plan["cancel_leaves"]
            .as_array()
            .unwrap()
            .iter()
            .zip(plan["cancels"].as_array().unwrap())
            .map(|(c, id)| {
                assert_eq!(&c["intent_id"], id);
                (
                    c["kind"].as_str().unwrap().into(),
                    c["leaves_qty"].as_i64().unwrap(),
                )
            })
            .collect();
        leaves.sort();
        assert_eq!(
            leaves,
            [("entry".to_string(), 24), ("protective".to_string(), 16)]
        );
        assert_eq!(plan["estimated_price"], "50.00");
        assert_eq!(snap["position"]["avg_entry_price"], "50.00");
        assert_eq!(
            snap["phases"],
            json!([
                {"start_bar": 0, "end_bar": 8, "name": "Research", "started": true},
                {"start_bar": 8, "end_bar": 11, "name": "Decide", "started": true},
                {"start_bar": 11, "end_bar": null, "name": "Enter", "started": true},
                {"start_bar": 14, "end_bar": 23, "name": "Manage", "started": false},
                {"start_bar": 23, "end_bar": 24, "name": "Exit", "started": false},
            ])
        );
        assert_eq!(
            lane(&snap, -2)["segs"],
            json!([{"start_bar": 10, "end_bar": 11, "kind": "answer"}])
        );
        assert_eq!(
            lane(&snap, -1)["segs"],
            json!([{"start_bar": 11, "end_bar": 13, "kind": "tool"}])
        );
        assert_eq!(
            snap["plan"]["levels"],
            json!([
                level("target1", "50.75", 25, Some("18.75"), 10),
                level("entry", "50.00", 16, None, 10),
                level("stop", "49.50", 40, Some("-24.80"), 10),
            ])
        );
        assert_eq!(
            snap["quote"],
            json!({"last": "50.00", "change": "0.35", "change_pct": "0.70"})
        );
        let rows = transcript(&snap);
        assert_eq!(
            rows[8..].to_vec(),
            vec![
                (10, -2, "Answered".into(), "You approved".into()),
                (11, -1, "Order".into(), "Entry submitted".into()),
                (12, -1, "Buy".into(), "Entry partially filled".into()),
            ]
        );
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn golden_bar_20_revises_the_plan_after_the_scale_out(owner: PgPool) {
        let s = scene(owner).await;
        to_bar_12(&s).await;
        to_bar_20(&s).await;
        let snap = s.snapshot().await;
        assert_consistent(&snap);
        assert_room_vector(&snap);
        assert_eq!(snap["market_pnl"], "30.50");
        assert_eq!(snap["position"]["avg_entry_price"], "50.03");
        // The order journal and the flatten preview carry the same marks.
        let mut t = tx::scoped_snapshot(&s.api, s.w.tenant()).await.unwrap();
        let journal = storage::orders_read::journal(&mut t, s.w.account())
            .await
            .unwrap();
        t.commit().await.unwrap();
        let item = serde_json::to_value(&journal.items[0]).unwrap();
        assert_eq!(item["display_id"], "R-2001");
        assert_eq!(
            (
                &item["avg_entry_price"],
                &item["mark_price"],
                &item["market_pnl"]
            ),
            (&json!("50.03"), &json!("50.80"), &json!("30.50"))
        );
        let plan = storage::orders_read::preview_flatten(&s.api, s.w.tenant(), s.w.account(), None)
            .await
            .unwrap();
        assert_eq!(plan.estimated_price.as_deref(), Some("50.80"));
        assert_eq!(
            serde_json::to_value(&plan).unwrap()["estimated_price"],
            "50.80"
        );
        assert_eq!(snap["plan"]["revision"], 2);
        assert_eq!(
            snap["plan"]["levels"],
            json!([
                level("target1", "50.75", 25, Some("18.00"), 10),
                level("stop_raised", "50.60", 15, Some("8.55"), 19),
                level("entry", "50.03", 40, None, 10),
                level("old_stop", "49.50", 15, None, 19),
            ])
        );
        let revisions = snap["plan"]["revisions"].as_array().unwrap();
        assert_eq!(
            (revisions[0]["bar"].clone(), revisions[1]["bar"].clone()),
            (json!(10), json!(19))
        );
        assert_eq!(
            snap["phases"],
            json!([
                {"start_bar": 0, "end_bar": 8, "name": "Research", "started": true},
                {"start_bar": 8, "end_bar": 11, "name": "Decide", "started": true},
                {"start_bar": 11, "end_bar": 14, "name": "Enter", "started": true},
                {"start_bar": 14, "end_bar": null, "name": "Manage", "started": true},
                {"start_bar": 23, "end_bar": 24, "name": "Exit", "started": false},
            ])
        );
        assert_eq!(crew(&snap)[7], "idle");
        // The fixture's titles use the Room's words for the same events.
        let rows = transcript(&snap);
        assert_eq!(
            rows[11..].to_vec(),
            vec![
                (13, -1, "Buy".into(), "Entry completed".into()),
                (15, 7, "Observe".into(), "Position under watch".into()),
                (19, 7, "Decision".into(), "Target 1 reached".into()),
                (20, -1, "Sell".into(), "Target 1 filled".into()),
            ]
        );
        assert_eq!(rows[5].3, "Gap risk challenged");
        assert_eq!(rows[6].3, "Plan v1 proposed");
        // Ennead_8: worst case on the 15 shares left after the scale-out.
        assert_eq!(
            snap["risk_now"],
            json!({"held_qty": 15, "avg_entry_price": "50.03", "protective_stop": "49.50",
                   "gap_offset": "0.60", "gap_price": "48.90", "loss_at_stop": "-7.95",
                   "loss_at_gap": "-16.95", "trailing_exit_close": "50.60", "final_target": null})
        );
        let handoffs = snap["handoffs"].as_array().unwrap();
        assert!(handoffs
            .iter()
            .any(|h| h["from"] == -2 && h["to"] == -1 && h["label"] == "Send the order"));
        assert!(handoffs.iter().any(|h| h["from"] == -1 && h["to"] == 7));
        assert!(handoffs.iter().any(|h| h["from"] == 7
            && h["to"] == -1
            && h["label"] == "Sell the scale-out at target 1"));
        // No Target 2 on @3: no target2 level and no hit_bar anywhere.
        assert!(snap["plan"]["levels"]
            .as_array()
            .unwrap()
            .iter()
            .all(|l| l["kind"] != "target2" && l.get("hit_bar").is_none()));
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn golden_bar_23_closes_with_the_receipts_cash_change(owner: PgPool) {
        let s = scene(owner).await;
        to_bar_12(&s).await;
        to_bar_20(&s).await;
        to_bar_23(&s).await;
        let snap = s.snapshot().await;
        assert_consistent(&snap);
        assert_room_vector(&snap);
        // Broker cash change of the expected receipt: gross 27.80 less 0.40 fees.
        assert_eq!(snap["market_pnl"], "27.40");
        // Flat, yet the entry survives for the "Bought 40 · avg 50.03" marker.
        assert_eq!(
            snap["trade"],
            json!({"entry_avg_price": "50.03", "entry_qty": 40})
        );
        let held = &snap["position_by_bar"];
        assert_eq!(held[11], json!({"shares": 0, "avg_entry_price": null}));
        assert_eq!(held[12], json!({"shares": 16, "avg_entry_price": "50.00"}));
        assert_eq!(held[13], json!({"shares": 40, "avg_entry_price": "50.03"}));
        assert_eq!(held[20], json!({"shares": 15, "avg_entry_price": "50.03"}));
        assert_eq!(held[23], json!({"shares": 0, "avg_entry_price": "50.03"}));
        assert_eq!(
            (
                &snap["plan"]["time_limit_bar"],
                &snap["plan"]["time_limit_label"]
            ),
            (&json!(23), &json!("10:23 ET"))
        );
        assert_eq!(
            snap["phases"],
            json!([
                {"start_bar": 0, "end_bar": 8, "name": "Research", "started": true},
                {"start_bar": 8, "end_bar": 11, "name": "Decide", "started": true},
                {"start_bar": 11, "end_bar": 14, "name": "Enter", "started": true},
                {"start_bar": 14, "end_bar": 22, "name": "Manage", "started": true},
                {"start_bar": 22, "end_bar": 24, "name": "Exit", "started": true},
            ])
        );
        assert_eq!(crew(&snap)[8], "think");
        assert_eq!(crew(&snap)[1], "done");
        assert_eq!(lane(&snap, -1)["done_bar"], 24);
        let pnl = snap["pnl_by_bar"].as_array().unwrap();
        assert_eq!(pnl[11], Value::Null);
        assert_eq!(
            (pnl[12].clone(), pnl[13].clone()),
            (json!("-0.10"), json!("0.60"))
        );
        assert_eq!(snap["spend_by_bar"][23], "0.72");
        // Scrubbing back shows the plan as it stood at that bar, not the closing one.
        let plans = snap["plan_by_bar"].as_array().unwrap();
        assert!(plans[..10].iter().all(Value::is_null), "no plan before 10");
        assert_eq!(plans[10]["revision"], 1);
        assert_eq!(
            plans[10]["levels"],
            json!([
                level("target1", "50.75", 25, Some("18.00"), 10),
                level("entry", "50.05", 40, None, 10),
                level("stop", "49.50", 40, Some("-24.80"), 10),
            ])
        );
        assert_eq!(
            plans[10]["invalidations"],
            strs(&[
                "The price trades at or below the $49.50 stop",
                "It is still open at 10:23 ET"
            ])
        );
        assert_eq!(plans[10]["revisions"].as_array().unwrap().len(), 1);
        assert_eq!(
            plans[12]["levels"][1],
            level("entry", "50.00", 16, None, 10)
        );
        assert_eq!(plans[18]["revision"], 1);
        assert_eq!(plans[19]["revision"], 2);
        assert_eq!(
            plans[20]["levels"],
            json!([
                level("target1", "50.75", 25, Some("18.00"), 10),
                level("stop_raised", "50.60", 15, Some("8.55"), 19),
                level("entry", "50.03", 40, None, 10),
                level("old_stop", "49.50", 15, None, 19),
            ])
        );
        assert_eq!(
            plans[20]["invalidations"],
            strs(&[
                "A one-minute close is at or below $50.60",
                "The price trades at or below the $49.50 stop",
                "It is still open at 10:23 ET"
            ])
        );
        assert_eq!(plans[23], snap["plan"]);

        // Account reads of the closed run: desk time, daily changes, the pinned change and the
        // per-strategy cost columns.
        let mut t = tx::scoped(&s.api, s.w.tenant()).await.unwrap();
        let summary = storage::summary::account_summary(&mut t, s.w.account())
            .await
            .unwrap();
        assert_eq!(
            summary.clock_now,
            Some("2026-11-20T15:23:00Z".parse().unwrap())
        );
        let history =
            storage::summary::equity_history_anchored(&mut t, s.w.account(), "1W", Some(0))
                .await
                .unwrap();
        assert_eq!(history.dates.last().map(String::as_str), Some("2026-11-20"));
        assert_eq!(history.changes.last().map(String::as_str), Some("27.40"));
        assert_eq!(history.changes[..6], ["0.00"; 6]);
        let anchor = history.anchor.unwrap();
        assert_eq!((anchor.index, anchor.change.as_str()), (0, "27.40"));
        assert_eq!(anchor.changes.len(), 7);
        assert_eq!(anchor.changes[6], "27.40");
        assert_eq!(anchor.changes[..6], ["0.00"; 6]);
        assert_eq!(anchor.change_pcts[6], anchor.change_pct);
        let pinned =
            storage::summary::equity_history_anchored(&mut t, s.w.account(), "1W", Some(6))
                .await
                .unwrap()
                .anchor
                .unwrap();
        assert_eq!(pinned.changes[0], "-27.40");
        assert_eq!(
            (pinned.change.as_str(), pinned.changes[6].as_str()),
            ("0.00", "0.00")
        );
        assert_eq!(
            summary
                .daily_loss
                .clone()
                .flatten()
                .and_then(|d| d.reset_label),
            Some("00:00 ET".into())
        );
        assert!(
            storage::summary::equity_history_anchored(&mut t, s.w.account(), "1W", Some(7))
                .await
                .is_err()
        );
        let perf = storage::summary::performance(&mut t, s.w.account())
            .await
            .unwrap();
        let row = &perf.by_strategy[0];
        assert_eq!(
            (row.gross, row.broker_fees),
            (dec("27.80"), Some(dec("0.40")))
        );
        // Net is gross less fees, model and other costs, so the two columns add back up.
        assert_eq!(row.model_and_other, Some(row.gross - dec("0.40") - row.net));
        t.commit().await.unwrap();
        let mut t = tx::scoped_snapshot(&s.api, s.w.tenant()).await.unwrap();
        let journal = storage::orders_read::journal(&mut t, s.w.account())
            .await
            .unwrap();
        let item = serde_json::to_value(&journal.items[0]).unwrap();
        assert_eq!(item["market_pnl"], "27.40");
        assert_eq!(item["mark_price"], "50.60");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_declined_run_ends_in_decide_with_your_answer(owner: PgPool) {
        let s = scene(owner).await;
        let mut declined = s.event(
            EventType::ApprovalDeclined,
            "account.admission",
            "declined",
            10,
        );
        declined.payload = json!({"decision_id": s.run.decision, "reason": "no"});
        declined.display = Some(TapeDisplay {
            bar: 10,
            role: -1,
            kind: "Gate".parse().unwrap(),
            title: "Proposal declined".into(),
            detail: "No paper order was sent.".into(),
            qty: 0,
            price: "0".parse().unwrap(),
        });
        declined.tape = true;
        s.append(declined).await;
        s.sql("UPDATE desk.decision SET status = 'declined' WHERE run_id = $1")
            .await;
        s.at_bar(10, "Declined").await;
        let snap = s.snapshot().await;
        assert_consistent(&snap);
        assert_eq!(
            snap["phases"],
            json!([
                {"start_bar": 0, "end_bar": 8, "name": "Research", "started": true},
                {"start_bar": 8, "end_bar": 11, "name": "Decide", "started": true},
            ])
        );
        assert_eq!(
            lane(&snap, -2)["segs"],
            json!([{"start_bar": 10, "end_bar": 11, "kind": "answer"}])
        );
        let rows = transcript(&snap);
        assert_eq!(
            rows[8..].to_vec(),
            vec![
                (10, -2, "Answered".into(), "You declined".into()),
                (10, -1, "Gate".into(), "Proposal declined".into()),
            ]
        );
        assert_eq!(crew(&snap)[7], "idle", "a finished run queues no one");
        // The declined cut: nothing after the decision bar, and no fill or exit handoff.
        assert!(snap["handoffs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["bar"].as_u64().unwrap() <= 10));
        assert!(snap["thoughts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["bar"].as_u64().unwrap() <= 10));
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_automatic_approval_reads_the_limits_it_rechecked(owner: PgPool) {
        let s = scene(owner).await;
        // Automatic execution: the grant carries no human disposition and no tape display.
        let mut granted = s.event(
            EventType::ApprovalGranted,
            "account.admission",
            "granted",
            10,
        );
        granted.payload = json!({"decision_id": s.run.decision});
        s.append(granted).await;
        s.sql("UPDATE desk.decision SET status = 'approved' WHERE run_id = $1")
            .await;
        s.at_bar(10, "Accepted").await;
        let snap = s.snapshot().await;
        let row = snap["transcript"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["kind"] == "Decision" && r["role"] == RoleKey::PortfolioPlanner.index())
            .filter(|r| r["title"] == "Cleared to trade")
            .expect("the automatic approval row")
            .clone();
        assert_eq!(
            row["detail"],
            "Every limit you set was rechecked: $24.80 planned loss against $25.00, \
             $46.60 gap case against $55.00. No approval is needed under this mandate."
        );
    }
}
