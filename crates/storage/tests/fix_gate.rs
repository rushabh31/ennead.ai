//! FIX-GATE (fix round 1): the live gate findings R1-1, R1-3/R4-1, R1-4a/b, R1-6, R1-8, R1-12,
//! R1-13, R3-6, R3-7, R4-7, R4-8, R4-10. Every handler runs as `desk_api` or `desk_worker`, so
//! row-level security and the grants are real; the owner pool only seeds and inspects. Nothing
//! contacts Alpaca: an unlock's broker reading is passed in.
#[path = "b1/live_entry.rs"]
mod live_entry;

use chrono::{DateTime, Utc};
use domain::error::{ApiError, ErrorCode};
use domain::ids::ConnectionId;
use domain::live::{ExpiryChoice, LiveAction, LiveAuthority, LiveLimits};
use rust_decimal_macros::dec;
use sqlx::PgPool;
use storage::live_access::{self, BrokerInput, BrokerReading, Idem, LiveAccessView, LiveBroker};
use storage::testkit::{role_pool, seeded, SeededTenant};
use storage::{tx, StorageError};
use uuid::Uuid;

/// Years ahead of the database clock (triggers read the database's own `now()`).
fn now() -> DateTime<Utc> {
    "2036-12-01T15:00:00Z".parse().unwrap()
}

fn limits() -> LiveLimits {
    LiveLimits {
        capital: dec!(2050),
        planned_loss: dec!(25),
        stress_limit: dec!(55),
        daily_loss: dec!(100),
    }
}

fn alpaca() -> BrokerInput {
    BrokerInput {
        broker: LiveBroker::Alpaca,
        alias: "Main".into(),
        credential_ref: "vault:alpaca-live".into(),
    }
}

fn reading() -> BrokerReading {
    BrokerReading {
        broker_account_ref: "PA-LIVE-0001".into(),
        cash: dec!(5000.00),
        positions: Vec::new(),
    }
}

fn api_error<T: std::fmt::Debug>(result: Result<T, StorageError>) -> ApiError {
    match result {
        Err(e) => e.into(),
        Ok(v) => panic!("expected a refusal, got {v:?}"),
    }
}

struct Live {
    owner: PgPool,
    api: PgPool,
    worker: PgPool,
    t: SeededTenant,
}

async fn live(owner: PgPool) -> Live {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let worker = role_pool(&owner, "desk_worker").await;
    Live {
        owner,
        api,
        worker,
        t,
    }
}

impl Live {
    async fn sql(&self, sql: &str) {
        sqlx::raw_sql(sql).execute(&self.owner).await.unwrap();
    }

    async fn try_sql(&self, sql: &str) -> Result<(), sqlx::Error> {
        sqlx::raw_sql(sql).execute(&self.owner).await.map(|_| ())
    }

    async fn scalar<T>(&self, sql: &str) -> T
    where
        T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + Unpin,
    {
        sqlx::query_scalar(sql)
            .fetch_one(&self.owner)
            .await
            .unwrap()
    }

    async fn paper_proof(&self) {
        let (tenant, account, mandate) = (
            self.t.ids.tenant,
            self.t.ids.paper_account,
            self.t.ids.mandate,
        );
        self.sql(&format!(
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
    }

    async fn unlocked(&self) -> LiveAccessView {
        let (tenant, user) = (self.t.ids.tenant, self.t.ids.user);
        live_access::save_broker(&self.api, tenant, user, alpaca(), true, now())
            .await
            .unwrap();
        self.paper_proof().await;
        live_access::save_limits(&self.api, tenant, user, limits(), true, now())
            .await
            .unwrap();
        live_access::save_authority(
            &self.api,
            tenant,
            user,
            LiveAuthority::Review,
            ExpiryChoice::Days7,
            true,
            now(),
        )
        .await
        .unwrap();
        live_access::unlock(&self.api, tenant, user, "GO LIVE", reading(), true, now())
            .await
            .unwrap()
    }

    /// A live intent of `kind` in `state`, inserted as the owner (the 0017 trigger still runs).
    async fn intent(&self, kind: &str, state: &str) -> Result<Uuid, sqlx::Error> {
        let id = Uuid::new_v4();
        let (tenant, account) = (self.t.ids.tenant, self.t.ids.live_account);
        let (side, order_type, limit) = match kind {
            "entry" => ("buy", "limit", "189.40"),
            _ => ("sell", "market", "NULL"),
        };
        let limit = if limit == "NULL" {
            "NULL".to_string()
        } else {
            format!("'{limit}'")
        };
        self.try_sql(&format!(
            "INSERT INTO desk.order_intent (tenant_id, account_id, environment, intent_id,
               client_order_id, kind, side, order_type, decision_digest, strategy_digest,
               instrument_id, quantity, limit_usd, fee_cap_usd, expires_at, state, leaves_qty,
               gateway)
             VALUES ('{tenant}', '{account}', 'live', '{id}', 'desk-{}', '{kind}', '{side}',
               '{order_type}', 'sha256:d', 'sha256:s', 'AAPL', 5, {limit}, 1, now() + interval '1 day',
               '{state}', 5, 'alpaca_live')",
            id.simple()
        ))
        .await?;
        Ok(id)
    }

    async fn state_of(&self, intent: Uuid) -> String {
        self.scalar(&format!(
            "SELECT state FROM desk.order_intent WHERE intent_id = '{intent}'"
        ))
        .await
    }

    async fn cancel_queued(&self, intent: Uuid) -> bool {
        self.scalar(&format!(
            "SELECT EXISTS (SELECT 1 FROM desk.outbox WHERE intent_id = '{intent}'
               AND event_type = 'cancel.requested' AND published_at IS NULL)"
        ))
        .await
    }

    async fn exit_allowed(&self, pool: &PgPool) -> Result<(), StorageError> {
        live_access::check_send_intent(
            pool,
            self.t.ids.tenant,
            self.t.ids.live_account,
            live_entry::any_intent(),
            true,
            now(),
            LiveAction::Exit,
        )
        .await
    }

    /// An open live lot of `qty` AAPL at `cost` (a live position at the venue).
    async fn open_lot(&self, qty: i64, cost: &str) {
        let (tenant, account, mandate) = (
            self.t.ids.tenant,
            self.t.ids.live_account,
            self.t.ids.mandate,
        );
        self.sql(&format!(
            "INSERT INTO desk.lot (tenant_id, lot_id, account_id, environment, mandate_id,
               instrument_id, open_execution_id, opened_at, quantity_initial, quantity_open,
               unit_cost_usd)
             VALUES ('{tenant}', gen_random_uuid(), '{account}', 'live', '{mandate}', 'AAPL',
               'exec-{}', now(), {qty}, {qty}, {cost})",
            Uuid::new_v4().simple()
        ))
        .await;
    }
}

mod platform_fix_gate {
    use super::*;

    // ---- R1-1 / R1-10 ------------------------------------------------------------------------

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn step_one_cannot_move_a_live_account_that_holds_shares(owner: PgPool) {
        let l = live(owner).await;
        l.unlocked().await;
        l.open_lot(5, "189.40").await;
        let (tenant, user) = (l.t.ids.tenant, l.t.ids.user);
        let robinhood = BrokerInput {
            broker: LiveBroker::RobinhoodMcp,
            alias: "RH".into(),
            credential_ref: "vault:rh-live".into(),
        };
        let e =
            api_error(live_access::save_broker(&l.api, tenant, user, robinhood, true, now()).await);
        assert_eq!(e.code, ErrorCode::Conflict);
        assert_eq!(e.message, live_access::LIVE_EXPOSURE_MESSAGE);
        let other_key = BrokerInput {
            credential_ref: "vault:another-key".into(),
            ..alpaca()
        };
        let e =
            api_error(live_access::save_broker(&l.api, tenant, user, other_key, true, now()).await);
        assert_eq!(e.code, ErrorCode::Conflict);
        // Only the alias may change (it re-locks, as every step change does).
        let renamed = BrokerInput {
            alias: "Renamed".into(),
            ..alpaca()
        };
        live_access::save_broker(&l.api, tenant, user, renamed, true, now())
            .await
            .unwrap();
        // The exits of the held shares still route.
        l.exit_allowed(&l.worker).await.unwrap();
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn exits_route_whatever_step_one_says_now(owner: PgPool) {
        let l = live(owner).await;
        l.unlocked().await;
        // Flat, so step 1 may move to Robinhood; a later exit (e.g. a leftover stop's cancel)
        // still goes to the intent's own Alpaca live gateway.
        let robinhood = BrokerInput {
            broker: LiveBroker::RobinhoodMcp,
            alias: "RH".into(),
            credential_ref: "vault:rh-live".into(),
        };
        live_access::save_broker(&l.api, l.t.ids.tenant, l.t.ids.user, robinhood, true, now())
            .await
            .unwrap();
        l.exit_allowed(&l.worker).await.unwrap();
        let mut t = tx::scoped(&l.api, l.t.ids.tenant).await.unwrap();
        live_access::check_exit(&mut t, l.t.ids.live_account, true, now())
            .await
            .unwrap();
        // The flag still matters, and a paper account is never a live exit.
        let e =
            api_error(live_access::check_exit(&mut t, l.t.ids.live_account, false, now()).await);
        assert_eq!(e.code, ErrorCode::LiveDisabled);
        let e =
            api_error(live_access::check_exit(&mut t, l.t.ids.paper_account, true, now()).await);
        assert_eq!(e.code, ErrorCode::LiveDisabled);
        drop(t);
        // An entry is refused (Robinhood live).
        let e = api_error(
            live_access::check_send_intent(
                &l.worker,
                l.t.ids.tenant,
                l.t.ids.live_account,
                live_entry::any_intent(),
                true,
                now(),
                LiveAction::Entry {
                    run_source: domain::live::RunSource::Market,
                    automatic: false,
                },
            )
            .await,
        );
        assert_eq!(e.code, ErrorCode::LiveDisabled);
    }

    // ---- R1-4a / R1-4b -----------------------------------------------------------------------

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn revoke_withdraws_unsent_and_working_live_entries(owner: PgPool) {
        let l = live(owner).await;
        l.unlocked().await;
        let ready = l.intent("entry", "ready").await.unwrap();
        let working = l.intent("entry", "partially_filled").await.unwrap();
        let resting = l.intent("entry", "acknowledged").await.unwrap();
        let stop = l.intent("protective", "acknowledged").await.unwrap();
        live_access::revoke(&l.api, l.t.ids.tenant, l.t.ids.user, "drill", true, now())
            .await
            .unwrap();
        for intent in [ready, working, resting] {
            assert_eq!(l.state_of(intent).await, "cancel_pending");
            assert!(l.cancel_queued(intent).await);
        }
        // Protection stays.
        assert_eq!(l.state_of(stop).await, "acknowledged");
        assert!(!l.cancel_queued(stop).await);
        // The cancels themselves are exits: they route after the revoke.
        l.exit_allowed(&l.worker).await.unwrap();
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_relock_and_an_expiry_withdraw_live_entries_too(owner: PgPool) {
        let l = live(owner).await;
        l.unlocked().await;
        let first = l.intent("entry", "ready").await.unwrap();
        // A change of terms re-locks.
        live_access::save_limits(&l.api, l.t.ids.tenant, l.t.ids.user, limits(), true, now())
            .await
            .unwrap();
        assert_eq!(l.state_of(first).await, "cancel_pending");

        // Unlock again, then let the authority expire.
        live_access::unlock(
            &l.api,
            l.t.ids.tenant,
            l.t.ids.user,
            "GO LIVE",
            reading(),
            true,
            now(),
        )
        .await
        .unwrap();
        let second = l.intent("entry", "ready").await.unwrap();
        // The worker's sweep (it cannot write live access) withdraws it once expired, and not
        // before.
        let early = live_access::withdraw_expired_entries(
            &l.worker,
            l.t.ids.tenant,
            l.t.ids.live_account,
            now(),
        )
        .await
        .unwrap();
        assert_eq!(early, 0);
        assert_eq!(l.state_of(second).await, "ready");
        let later = now() + chrono::Duration::days(8);
        let n = live_access::withdraw_expired_entries(
            &l.worker,
            l.t.ids.tenant,
            l.t.ids.live_account,
            later,
        )
        .await
        .unwrap();
        assert_eq!(n, 1);
        assert_eq!(l.state_of(second).await, "cancel_pending");
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_unlock_withdraws_entries_left_from_an_earlier_authority(owner: PgPool) {
        let l = live(owner).await;
        l.unlocked().await;
        let entry = l.intent("entry", "ready").await.unwrap();
        live_access::revoke(&l.api, l.t.ids.tenant, l.t.ids.user, "drill", true, now())
            .await
            .unwrap();
        // The worker refused it `local:live_disabled` and returned it to ready (R1-4b).
        l.sql(&format!(
            "UPDATE desk.order_intent SET state = 'ready' WHERE intent_id = '{entry}';
             UPDATE desk.outbox SET published_at = now() WHERE intent_id = '{entry}'"
        ))
        .await;
        live_access::unlock(
            &l.api,
            l.t.ids.tenant,
            l.t.ids.user,
            "GO LIVE",
            reading(),
            true,
            now(),
        )
        .await
        .unwrap();
        assert_eq!(l.state_of(entry).await, "cancel_pending");
        assert!(l.cancel_queued(entry).await);
    }

    // ---- R1-8 --------------------------------------------------------------------------------

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_database_refuses_a_live_entry_intent_while_locked(owner: PgPool) {
        let l = live(owner).await;
        let refused = l.intent("entry", "ready").await.unwrap_err();
        assert!(
            refused.to_string().contains("unlocked live access"),
            "{refused}"
        );
        l.unlocked().await;
        l.intent("entry", "ready").await.unwrap();
        live_access::revoke(&l.api, l.t.ids.tenant, l.t.ids.user, "drill", true, now())
            .await
            .unwrap();
        assert!(l.intent("entry", "ready").await.is_err());
        // Exits and protection are never held back by it.
        l.intent("exit", "ready").await.unwrap();
        l.intent("protective", "ready").await.unwrap();
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_worker_cannot_widen_scopes_or_reroute_a_connection(owner: PgPool) {
        let l = live(owner).await;
        for sql in [
            "UPDATE desk.membership SET scopes = scopes || ARRAY['live:unlock']",
            "UPDATE desk.broker_connection SET environment = 'live'",
            "UPDATE desk.broker_connection SET broker = 'alpaca'",
            "UPDATE desk.broker_connection SET external_account_ref = 'x'",
            "UPDATE desk.broker_connection SET support_status = 'draft'",
        ] {
            let mut t = tx::scoped(&l.worker, l.t.ids.tenant).await.unwrap();
            let out = sqlx::query(sql).execute(&mut *t).await;
            assert!(out.is_err(), "desk_worker must not run {sql}");
        }
    }

    // ---- R1-3 / R4-1 -------------------------------------------------------------------------

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn the_live_allocation_is_shared_by_the_whole_account(owner: PgPool) {
        let l = live(owner).await;
        l.unlocked().await;
        // 1900 already at the venue (another live mandate's position).
        l.open_lot(10, "190.00").await;
        let mut t = tx::scoped(&l.api, l.t.ids.tenant).await.unwrap();
        assert_eq!(
            storage::limits::live_committed(&mut t, l.t.ids.live_account)
                .await
                .unwrap(),
            dec!(1900)
        );
        // 1900 + 151 > 2050: refused, though one mandate alone would fit.
        let e = api_error(
            storage::limits::check_live_account(
                &mut t,
                l.t.ids.live_account,
                dec!(151),
                dec!(5),
                now(),
            )
            .await,
        );
        assert_eq!(
            (e.code, e.gate),
            (
                ErrorCode::PolicyRejected,
                Some(domain::enums::GateCode::InsufficientCapital)
            )
        );
        storage::limits::check_live_account(
            &mut t,
            l.t.ids.live_account,
            dec!(150),
            dec!(5),
            now(),
        )
        .await
        .unwrap();
        // Planned loss beyond the live daily ceiling is refused.
        let e = api_error(
            storage::limits::check_live_account(
                &mut t,
                l.t.ids.live_account,
                dec!(10),
                dec!(100.01),
                now(),
            )
            .await,
        );
        assert_eq!(e.gate, Some(domain::enums::GateCode::DailyLossLatched));
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn without_saved_live_limits_the_account_check_refuses(owner: PgPool) {
        let l = live(owner).await;
        let mut t = tx::scoped(&l.api, l.t.ids.tenant).await.unwrap();
        let e = api_error(
            storage::limits::check_live_account(
                &mut t,
                l.t.ids.live_account,
                dec!(1),
                dec!(1),
                now(),
            )
            .await,
        );
        assert_eq!(e.code, ErrorCode::LiveDisabled);
    }

    // ---- R3-6 --------------------------------------------------------------------------------

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn only_approved_reviewed_strategy_versions_open_live_risk(owner: PgPool) {
        let l = live(owner).await;
        let mut t = tx::scoped(&l.api, l.t.ids.tenant).await.unwrap();
        for version in ["range-breakout@3", "event-continuation@3", "missing@1"] {
            let e = api_error(live_access::check_strategy(&mut t, version).await);
            assert_eq!(e.code, ErrorCode::LiveDisabled, "{version}");
            assert_eq!(e.message, live_access::STRATEGY_NOT_APPROVED);
        }
        drop(t);
        // Approved but unreviewed: still refused. Approved and reviewed: allowed.
        l.sql(
            "UPDATE desk.strategy_version SET status = 'approved'
              WHERE strategy_version_id = 'range-breakout@3'",
        )
        .await;
        let mut t = tx::scoped(&l.api, l.t.ids.tenant).await.unwrap();
        assert!(live_access::check_strategy(&mut t, "range-breakout@3")
            .await
            .is_err());
        drop(t);
        l.sql(
            "UPDATE desk.strategy_version
                SET manifest = jsonb_set(manifest, '{reviewer}', '\"risk-review\"')
              WHERE strategy_version_id = 'range-breakout@3'",
        )
        .await;
        let mut t = tx::scoped(&l.api, l.t.ids.tenant).await.unwrap();
        live_access::check_strategy(&mut t, "range-breakout@3")
            .await
            .unwrap();
        assert!(!live_access::strategy_live_approved(Some((
            "approved",
            Some("unreviewed")
        ))));
        assert!(!live_access::strategy_live_approved(Some((
            "canary",
            Some("x")
        ))));
        assert!(!live_access::strategy_live_approved(None));
    }

    // ---- R3-7 --------------------------------------------------------------------------------

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_mandate_label_selects_the_market_version_on_market_runs(owner: PgPool) {
        let l = live(owner).await;
        // The seeded mandate was created by label (Event continuation), pinning its fixture id.
        let mut t = tx::scoped(&l.api, l.t.ids.tenant).await.unwrap();
        let m = storage::research::mandate_state(&mut t, l.t.ids.mandate, None, None)
            .await
            .unwrap();
        let pinned: Vec<String> = l
            .scalar(
                "SELECT strategy_version_ids FROM desk.mandate_version WHERE revision = 1 LIMIT 1",
            )
            .await;
        for id in &pinned {
            assert!(m.strategies.contains(id));
            // Ennead_8: a pinned version keeps its fixed market sibling (MARKET_SIBLING), not the
            // label's newest market version: the seed's @3 gets @4, never @6.
            let siblings = domain::policy::market_strategies_for(std::slice::from_ref(id));
            assert!(siblings.len() > 1, "{id} has a market sibling");
            assert!(siblings.iter().all(|s| m.strategies.contains(s)), "{m:?}");
        }
        // The pinned twins lead; owner decision 2026-12-03: a PAPER mandate (this one) then adds
        // every other Market version, @6 included (live keeps the twins only: int_paper_widening).
        assert_eq!(
            m.strategies[..2],
            domain::policy::market_strategies_for(&pinned)[..]
        );
        assert!(m.strategies.iter().any(|s| s == "event-continuation@6"));
        // The market ids are those of strategies/market/*/manifest.json, by name.
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../strategies/market");
        for entry in std::fs::read_dir(dir).unwrap() {
            let manifest: serde_json::Value = serde_json::from_str(
                &std::fs::read_to_string(entry.unwrap().path().join("manifest.json")).unwrap(),
            )
            .unwrap();
            // Ennead_8: every market version is either the one its label selects or the fixed
            // market sibling (`market_strategies_for`) of a fixture version of the same label, so
            // event-continuation@4 and @6 both stay reachable by pinned id.
            let id = manifest["strategy_version_id"].as_str().unwrap();
            let name = manifest["name"].as_str().unwrap();
            let fixture_root =
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../strategies");
            let sibling_of_fixture = std::fs::read_dir(&fixture_root)
                .unwrap()
                .filter_map(|e| {
                    std::fs::read_to_string(e.unwrap().path().join("manifest.json")).ok()
                })
                .map(|text| serde_json::from_str::<serde_json::Value>(&text).unwrap())
                .any(|f| {
                    f["name"].as_str() == Some(name)
                        && domain::policy::market_strategies_for(&[f["strategy_version_id"]
                            .as_str()
                            .unwrap()
                            .to_string()])
                        .iter()
                        .any(|m| m == id)
                });
            // The TA library manifests (ema-crossover, ...) are Market-only: no fixture version
            // shares their name, so no label selects them and no fixture pin has them as sibling.
            // They are chosen by pinned id only; this assertion covers the labelled versions.
            let has_fixture_namesake = std::fs::read_dir(&fixture_root)
                .unwrap()
                .filter_map(|e| {
                    std::fs::read_to_string(e.unwrap().path().join("manifest.json")).ok()
                })
                .map(|text| serde_json::from_str::<serde_json::Value>(&text).unwrap())
                .any(|f| f["name"].as_str() == Some(name));
            if !has_fixture_namesake {
                continue;
            }
            assert!(
                domain::policy::market_strategy_id_for_label(name) == Some(id)
                    || sibling_of_fixture,
                "{id}"
            );
        }
        // A fixture run reads the pinned versions as stored (the fixture pins are unchanged).
        l.paper_proof().await;
        let run =
            domain::ids::RunId::from_uuid("00000000-0000-4000-8000-0000000000a1".parse().unwrap());
        let m = storage::research::mandate_state(&mut t, l.t.ids.mandate, None, Some(run))
            .await
            .unwrap();
        assert_eq!(m.strategies, pinned);
    }

    // ---- R1-6 --------------------------------------------------------------------------------

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_unlock_never_commits_a_placeholder_or_a_stale_reading(owner: PgPool) {
        let l = live(owner).await;
        let (tenant, user) = (l.t.ids.tenant, l.t.ids.user);
        live_access::save_broker(&l.api, tenant, user, alpaca(), true, now())
            .await
            .unwrap();
        l.paper_proof().await;
        live_access::save_limits(&l.api, tenant, user, limits(), true, now())
            .await
            .unwrap();
        live_access::save_authority(
            &l.api,
            tenant,
            user,
            LiveAuthority::Review,
            ExpiryChoice::Days7,
            true,
            now(),
        )
        .await
        .unwrap();
        for placeholder in ["unread", "pending:abc"] {
            let e = api_error(
                live_access::unlock(
                    &l.api,
                    tenant,
                    user,
                    "GO LIVE",
                    BrokerReading {
                        broker_account_ref: placeholder.into(),
                        cash: dec!(0),
                        positions: Vec::new(),
                    },
                    true,
                    now(),
                )
                .await,
            );
            assert_eq!(e.code, ErrorCode::Conflict, "{placeholder}");
        }
        // A reading taken for another connection than the one chosen now.
        let e = api_error(
            live_access::unlock_checked(
                &l.api,
                tenant,
                user,
                "GO LIVE",
                Some(ConnectionId::from_uuid(Uuid::new_v4())),
                reading(),
                true,
                now(),
                None,
            )
            .await,
        );
        assert_eq!(e.code, ErrorCode::Conflict);
        let (chosen, _, _) = live_access::chosen_connection(&l.api, tenant)
            .await
            .unwrap()
            .unwrap();
        let v = live_access::unlock_checked(
            &l.api,
            tenant,
            user,
            "GO LIVE",
            Some(chosen),
            reading(),
            true,
            now(),
            None,
        )
        .await
        .unwrap();
        assert!(v.unlocked);
        // With a position held, a re-unlock may not bind another venue account.
        live_access::revoke(&l.api, tenant, user, "drill", true, now())
            .await
            .unwrap();
        l.open_lot(1, "10.00").await;
        let e = api_error(
            live_access::unlock(
                &l.api,
                tenant,
                user,
                "GO LIVE",
                BrokerReading {
                    broker_account_ref: "PA-LIVE-OTHER".into(),
                    cash: dec!(10),
                    positions: Vec::new(),
                },
                true,
                now(),
            )
            .await,
        );
        assert_eq!(e.code, ErrorCode::Conflict);
    }

    // ---- R1-12 / R1-13 -----------------------------------------------------------------------

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_session_authority_ends_at_the_venue_calendar_close(owner: PgPool) {
        let l = live(owner).await;
        let (tenant, user) = (l.t.ids.tenant, l.t.ids.user);
        let v = live_access::get_live_access(&l.api, tenant, true, now())
            .await
            .unwrap();
        assert!(!v.revocable);
        live_access::save_broker(&l.api, tenant, user, alpaca(), true, now())
            .await
            .unwrap();
        // A half day: the venue closes at 13:00 New York (18:00 UTC).
        l.sql(&format!(
            "INSERT INTO desk.market_session (tenant_id, connection_id, session_date, open_at,
               close_at, fetched_at)
             SELECT tenant_id, connection_id, '2036-12-01', '2036-12-01T14:30:00Z',
                    '2036-12-01T18:00:00Z', now()
               FROM desk.broker_connection
              WHERE tenant_id = '{tenant}' AND environment = 'paper' AND broker = 'alpaca'
              LIMIT 1"
        ))
        .await;
        let v = live_access::save_authority(
            &l.api,
            tenant,
            user,
            LiveAuthority::Review,
            ExpiryChoice::Session,
            true,
            now(),
        )
        .await
        .unwrap();
        let half_day: DateTime<Utc> = "2036-12-01T18:00:00Z".parse().unwrap();
        assert_eq!(v.authority_expires_at, Some(half_day));
        assert!(v.revocable);
        // After expiry the view still offers revoke, and revoke answers.
        let later = half_day + chrono::Duration::hours(1);
        let v = live_access::get_live_access(&l.api, tenant, true, later)
            .await
            .unwrap();
        assert!(v.revocable);
        live_access::revoke(&l.api, tenant, user, "after expiry", true, later)
            .await
            .unwrap();
    }

    // ---- R4-8 --------------------------------------------------------------------------------

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_repeated_idempotency_key_replays_and_a_reused_one_conflicts(owner: PgPool) {
        let l = live(owner).await;
        let (tenant, user) = (l.t.ids.tenant, l.t.ids.user);
        live_access::save_broker(&l.api, tenant, user, alpaca(), true, now())
            .await
            .unwrap();
        let body = serde_json::json!({"capital": "2050.00"});
        let first = live_access::save_limits_idem(
            &l.api,
            tenant,
            user,
            limits(),
            true,
            now(),
            Some(Idem::new("limits-key-1", &body)),
        )
        .await
        .unwrap();
        let revisions: i32 = l.scalar("SELECT revision FROM desk.live_access").await;
        let again = live_access::save_limits_idem(
            &l.api,
            tenant,
            user,
            limits(),
            true,
            now(),
            Some(Idem::new("limits-key-1", &body)),
        )
        .await
        .unwrap();
        assert_eq!(first, again);
        assert_eq!(
            l.scalar::<i32>("SELECT revision FROM desk.live_access")
                .await,
            revisions,
            "a replay changes nothing"
        );
        let e = api_error(
            live_access::save_limits_idem(
                &l.api,
                tenant,
                user,
                limits(),
                true,
                now(),
                Some(Idem::new(
                    "limits-key-1",
                    &serde_json::json!({"capital": "1.00"}),
                )),
            )
            .await,
        );
        assert_eq!(e.code, ErrorCode::IdempotencyConflict);
    }

    // ---- R4-10 -------------------------------------------------------------------------------

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn out_of_range_live_limits_are_a_validation_error(owner: PgPool) {
        let l = live(owner).await;
        let (tenant, user) = (l.t.ids.tenant, l.t.ids.user);
        let huge = LiveLimits {
            capital: dec!(10000000000000000),
            stress_limit: dec!(10000000000000000),
            daily_loss: dec!(10000000000000000),
            planned_loss: dec!(25),
        };
        let e = api_error(live_access::save_limits(&l.api, tenant, user, huge, true, now()).await);
        assert_eq!(e.code, ErrorCode::Validation);
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_published_model_profile_never_becomes_a_draft_again(owner: PgPool) {
        let l = live(owner).await;
        let published: i64 = l
            .scalar("SELECT count(*) FROM desk.model_profile_version WHERE status <> 'draft'")
            .await;
        assert!(published > 0);
        let refused = l
            .try_sql(
                "UPDATE desk.model_profile_version SET status = 'draft' WHERE status <> 'draft'",
            )
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("never becomes a draft"),
            "{refused}"
        );
    }

    // ---- R3-3 / R4-5 (limits) ----------------------------------------------------------------

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn an_open_market_lot_is_marked_from_market_data_or_fails_closed(owner: PgPool) {
        let l = live(owner).await;
        l.unlocked().await;
        let (tenant, live_account) = (l.t.ids.tenant, l.t.ids.live_account);
        let mandate = Uuid::new_v4();
        let run = Uuid::new_v4();
        let c: Uuid = l
            .scalar(&format!(
                "SELECT connection_id FROM desk.broker_connection
                  WHERE account_id = '{live_account}' AND broker = 'alpaca'"
            ))
            .await;
        let paper = l.t.ids.mandate;
        // A live mandate, a Market run on it, its entry fill journal and the open lot.
        l.sql(&format!(
            "INSERT INTO desk.mandate (tenant_id, mandate_id, account_id, environment,
               current_revision, active_revision)
             VALUES ('{tenant}', '{mandate}', '{live_account}', 'live', 1, 1);
             INSERT INTO desk.mandate_version (tenant_id, mandate_id, revision, status, name,
               capital_usd, planned_loss_usd, stress_limit_usd, daily_loss_usd,
               daily_model_budget_usd, authority, strategy_version_ids, policy, policy_digest)
             SELECT tenant_id, '{mandate}', 1, 'active', 'Live market', capital_usd,
               planned_loss_usd, stress_limit_usd, daily_loss_usd, daily_model_budget_usd,
               'review', ARRAY['range-breakout@3'], policy, policy_digest
               FROM desk.mandate_version WHERE mandate_id = '{paper}' AND revision = 1;
             INSERT INTO desk.workflow_run (tenant_id, run_id, display_id, account_id, environment,
               mandate_id, mandate_revision, variant, fixture, trigger, status, profile_pins,
               idempotency_key, request_hash, created_at, run_source, market_symbol,
               market_connection_id)
             VALUES ('{tenant}', '{run}', 'R-4001', '{live_account}', 'live', '{mandate}', 1,
               'full_team', NULL, 'manual', 'Open', '[]', 'market-run', 'h',
               '2036-12-01T14:40:00Z', 'market', 'AAPL', '{c}');
             INSERT INTO desk.run_clock (tenant_id, run_id, clock_kind, session_start, bar,
               last_bar, pace_mode)
             VALUES ('{tenant}', '{run}', 'wall', '2036-12-01T14:30:00Z', 10, 389, 'stream');
             INSERT INTO desk.journal_transaction (tenant_id, journal_id, account_id, environment,
               source_key, kind, mandate_id, run_id, occurred_at)
             VALUES ('{tenant}', gen_random_uuid(), '{live_account}', 'live', 'exec:M1',
               'entry_fill', '{mandate}', '{run}', '2036-12-01T14:41:00Z');
             INSERT INTO desk.lot (tenant_id, lot_id, account_id, environment, mandate_id,
               instrument_id, open_execution_id, opened_at, quantity_initial, quantity_open,
               unit_cost_usd)
             VALUES ('{tenant}', gen_random_uuid(), '{live_account}', 'live', '{mandate}', 'AAPL',
               'M1', '2036-12-01T14:41:00Z', 4, 4, 190.00);"
        ))
        .await;
        let mandate = domain::ids::MandateId::from_uuid(mandate);
        // No market data at all: the lot's result is unknown, so entries fail closed.
        let mut t = tx::scoped(&l.api, tenant).await.unwrap();
        assert!(
            storage::limits::unmarked_market_lots(&mut t, mandate, now())
                .await
                .unwrap()
        );
        let state = storage::limits::loss_state(&mut t, mandate, now())
            .await
            .unwrap();
        assert!(state.unmarked && state.latched);
        assert_eq!(state.daily_headroom, dec!(0));
        assert_eq!(
            state.latch_reason.as_deref(),
            Some(storage::limits::UNMARKED_MESSAGE)
        );
        let e = api_error(
            storage::limits::check_live_account(&mut t, live_account, dec!(1), dec!(1), now())
                .await,
        );
        assert_eq!(e.message, storage::limits::UNMARKED_MESSAGE);
        t.rollback().await.unwrap();
        // The latch was only reported: nothing was stored.
        let stored: i64 = l
            .scalar("SELECT count(*) FROM desk.mandate_risk_state WHERE latched_at IS NOT NULL")
            .await;
        assert_eq!(stored, 0);

        // A fresh quote: marked at the bid, 4 x (185.00 - 190.00) = 20.00 of loss.
        let conn = ConnectionId::from_uuid(c);
        let mut w = tx::scoped(&l.api, tenant).await.unwrap();
        storage::market_data::set_universe(
            &mut w,
            conn,
            &market::Universe::new(["AAPL"]).unwrap(),
            None,
        )
        .await
        .unwrap();
        w.commit().await.unwrap();
        let ts = now() - chrono::Duration::seconds(1);
        let mut w = tx::scoped(&l.worker, tenant).await.unwrap();
        storage::market_data::record_quotes(
            &mut w,
            conn,
            &[market::source::MarketQuote {
                symbol: "AAPL".into(),
                bid: dec!(185.00),
                ask: dec!(185.05),
                bid_size: dec!(1),
                ask_size: dec!(1),
                venue_ts: ts,
                received_at: ts,
                feed: "iex".into(),
            }],
        )
        .await
        .unwrap();
        w.commit().await.unwrap();
        let mut t = tx::scoped(&l.api, tenant).await.unwrap();
        assert!(
            !storage::limits::unmarked_market_lots(&mut t, mandate, now())
                .await
                .unwrap()
        );
        let state = storage::limits::loss_state(&mut t, mandate, now())
            .await
            .unwrap();
        assert!(!state.unmarked);
        assert_eq!(state.daily_loss_used, dec!(20.00));
        let (used, unmarked) = storage::limits::live_daily_loss(&mut t, live_account, now())
            .await
            .unwrap();
        assert_eq!((used, unmarked), (dec!(20.00), false));
        // 20 used + 81 planned > 100 ceiling; 20 + 80 is at the ceiling.
        assert!(storage::limits::check_live_account(
            &mut t,
            live_account,
            dec!(1),
            dec!(81),
            now()
        )
        .await
        .is_err());
        storage::limits::check_live_account(&mut t, live_account, dec!(1), dec!(80), now())
            .await
            .unwrap();
        // A quote older than the connection's freshness limit is no mark: fail closed again.
        let stale = now() + chrono::Duration::hours(1);
        assert!(
            storage::limits::unmarked_market_lots(&mut t, mandate, stale)
                .await
                .unwrap()
        );
    }

    // ---- R1-1 boundaries: exits only, flag always ----------------------------------------------

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn only_exits_pass_a_locked_live_account_and_nothing_passes_without_the_flag(
        owner: PgPool,
    ) {
        let l = live(owner).await;
        let intent = std::cell::Cell::new(live_entry::any_intent());
        let send = |flag: bool, action: LiveAction, at: DateTime<Utc>| {
            live_access::check_send_intent(
                &l.worker,
                l.t.ids.tenant,
                l.t.ids.live_account,
                intent.get(),
                flag,
                at,
                action,
            )
        };
        let entry = LiveAction::Entry {
            run_source: domain::live::RunSource::Market,
            automatic: false,
        };
        let refused = |r: Result<(), StorageError>| {
            let e = api_error(r);
            assert_eq!(e.code, ErrorCode::LiveDisabled);
        };
        // Never unlocked: an exit (stop, cancel, exit, flatten) passes with the flag, an entry
        // never; with the flag off nothing passes.
        send(true, LiveAction::Exit, now()).await.unwrap();
        refused(send(false, LiveAction::Exit, now()).await);
        refused(send(true, entry, now()).await);
        refused(send(false, entry, now()).await);
        // Unlocked: both pass with the flag; neither without it. The entry is one whose
        // decision names a strategy version approved for live (review E).
        l.unlocked().await;
        intent.set(
            live_entry::approved_live_entry(
                &l.owner,
                l.t.ids.tenant,
                l.t.ids.user,
                l.t.ids.paper_account,
                l.t.ids.mandate,
                l.t.ids.live_account,
                now(),
            )
            .await,
        );
        send(true, entry, now()).await.unwrap();
        send(true, LiveAction::Exit, now()).await.unwrap();
        refused(send(false, entry, now()).await);
        refused(send(false, LiveAction::Exit, now()).await);
        // Expired (wall clock past the 7-day authority): entry refused, exit passes.
        let expired = now() + chrono::Duration::days(8);
        refused(send(true, entry, expired).await);
        send(true, LiveAction::Exit, expired).await.unwrap();
        // Revoked: the same.
        live_access::revoke(&l.api, l.t.ids.tenant, l.t.ids.user, "drill", true, now())
            .await
            .unwrap();
        refused(send(true, entry, now()).await);
        send(true, LiveAction::Exit, now()).await.unwrap();
        refused(send(false, LiveAction::Exit, now()).await);
        // A paper account is never a live exit.
        let e = api_error(
            live_access::check_send_intent(
                &l.worker,
                l.t.ids.tenant,
                l.t.ids.paper_account,
                live_entry::any_intent(),
                true,
                now(),
                LiveAction::Exit,
            )
            .await,
        );
        assert_eq!(e.code, ErrorCode::LiveDisabled);
    }

    // ---- R4-10: account-level venue fees -------------------------------------------------------

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn account_level_venue_fees_count_toward_the_live_daily_loss(owner: PgPool) {
        let l = live(owner).await;
        l.unlocked().await;
        let (tenant, account) = (l.t.ids.tenant, l.t.ids.live_account);
        let journal = Uuid::new_v4();
        l.sql(&format!(
            "INSERT INTO desk.journal_transaction (tenant_id, journal_id, account_id, environment,
               source_key, kind, occurred_at)
             VALUES ('{tenant}', '{journal}', '{account}', 'live', 'venue_fee:{account}:A1', 'fee',
               '2036-12-01T14:50:00Z');
             INSERT INTO desk.posting (tenant_id, journal_id, line, ledger_account, amount)
             VALUES ('{tenant}', '{journal}', 1, 'expense:broker_fees', 96.00),
                    ('{tenant}', '{journal}', 2, 'cash:broker:trade_date', -96.00);"
        ))
        .await;
        let mut t = tx::scoped(&l.api, tenant).await.unwrap();
        assert_eq!(
            storage::limits::account_fees_today(&mut t, account, now())
                .await
                .unwrap(),
            dec!(96.00)
        );
        assert_eq!(
            storage::limits::live_daily_loss(&mut t, account, now())
                .await
                .unwrap(),
            (dec!(96.00), false)
        );
        // 96 + 5 planned > 100 ceiling.
        let e = api_error(
            storage::limits::check_live_account(&mut t, account, dec!(1), dec!(5), now()).await,
        );
        assert_eq!(e.gate, Some(domain::enums::GateCode::DailyLossLatched));
        storage::limits::check_live_account(&mut t, account, dec!(1), dec!(4), now())
            .await
            .unwrap();
        // The next loss day starts again.
        let tomorrow = now() + chrono::Duration::days(1);
        assert_eq!(
            storage::limits::account_fees_today(&mut t, account, tomorrow)
                .await
                .unwrap(),
            dec!(0)
        );
    }
}
