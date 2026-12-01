//! Ennead_8 (rulings §11): event-continuation@6 joins the live strategy set; the fixture-only @5
//! never does. Every live condition (a)-(d) still applies. Handlers run as `desk_api`; the owner
//! pool only sets up strategy review state. Alpaca live has never been exercised against the real
//! service: nothing here talks to a venue.
use domain::error::{ApiError, ErrorCode};
use domain::live::RunSource;
use sqlx::PgPool;
use storage::live_access;
use storage::testkit::{role_pool, seeded};
use storage::tx;

async fn approve_and_review(owner: &PgPool, version: &str) {
    sqlx::query(
        "UPDATE desk.strategy_version
            SET status = 'approved', manifest = jsonb_set(manifest, '{reviewer}', '\"risk-review\"')
          WHERE strategy_version_id = $1",
    )
    .bind(version)
    .execute(owner)
    .await
    .unwrap();
}

mod platform_live_target2 {
    use super::*;

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn live_admits_at6_once_reviewed_and_never_at5(owner: PgPool) {
        let t = seeded(&owner).await;
        let api = role_pool(&owner, "desk_api").await;
        let check = |v: &'static str| {
            let api = api.clone();
            async move {
                let mut tr = tx::scoped(&api, t.ids.tenant).await.unwrap();
                live_access::check_strategy(&mut tr, v).await
            }
        };
        // Unreviewed draft market version: refused, like every market version before review.
        let e: ApiError = check("event-continuation@6").await.unwrap_err().into();
        assert_eq!(e.code, ErrorCode::LiveDisabled);
        approve_and_review(&owner, "event-continuation@6").await;
        check("event-continuation@6").await.unwrap();
        // The fixture-only @5 (and @3) are never live, even approved and reviewed.
        for v in ["event-continuation@5", "event-continuation@3"] {
            approve_and_review(&owner, v).await;
            let e: ApiError = check(v).await.unwrap_err().into();
            assert_eq!(e.code, ErrorCode::LiveDisabled, "{v}");
            assert_eq!(e.message, live_access::STRATEGY_NOT_APPROVED);
        }
        // An approved @6 opens nothing by itself: the live gate (a)-(d) still refuses an entry
        // with the operator flag off, and with it on before the five steps and GO LIVE.
        for operator in [false, true] {
            let mut tr = tx::scoped(&api, t.ids.tenant).await.unwrap();
            let e: ApiError = live_access::check_entry(
                &mut tr,
                t.ids.live_account,
                operator,
                chrono::Utc::now(),
                RunSource::Market,
                false,
            )
            .await
            .unwrap_err()
            .into();
            assert_eq!(e.code, ErrorCode::LiveDisabled, "operator flag {operator}");
        }
    }
}
