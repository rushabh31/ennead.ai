//! Ennead_8 rulings §7/§16: `Mandate.runnable_fixtures` lists the fixtures a mandate's pinned
//! strategies may run (`domain::policy::fixture_strategies_for` over each fixture's primary pair).
//! A @3 mandate runs the two @3 fixtures; a @5 mandate also runs `earnings-session-t2`.
use domain::enums::FixtureId::{self, EarningsSession, EarningsSessionT2, WideSpreadSession};
use sqlx::PgPool;
use storage::mandates;
use storage::testkit::{role_pool, seeded};
use storage::tx;

fn pins(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_v3_mandate_runs_the_two_v3_fixtures_and_a_v5_mandate_runs_all_three() {
    let v3: Vec<FixtureId> = mandates::runnable_fixtures(&pins(&["event-continuation@3"]));
    assert_eq!(v3, vec![EarningsSession, WideSpreadSession]);
    let v5 = mandates::runnable_fixtures(&pins(&["event-continuation@5"]));
    assert_eq!(
        v5,
        vec![EarningsSession, WideSpreadSession, EarningsSessionT2]
    );
    assert!(mandates::runnable_fixtures(&pins(&["range-breakout@2"])).is_empty());
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_mandate_dto_carries_runnable_fixtures_for_the_pinned_version(owner: PgPool) {
    let t = seeded(&owner).await;
    let api = role_pool(&owner, "desk_api").await;
    let get = |id| {
        let api = api.clone();
        let tenant = t.ids.tenant;
        async move {
            let mut tx = tx::scoped(&api, tenant).await.unwrap();
            let m = mandates::get(&mut tx, id).await.unwrap();
            tx.commit().await.unwrap();
            m
        }
    };
    let seed = get(t.ids.mandate).await;
    assert_eq!(seed.strategy_version_ids, vec!["event-continuation@3"]);
    assert_eq!(
        seed.runnable_fixtures,
        vec![EarningsSession, WideSpreadSession]
    );

    sqlx::query(
        "UPDATE desk.mandate_version SET strategy_version_ids = ARRAY['event-continuation@5']",
    )
    .execute(&owner)
    .await
    .unwrap();
    let v5 = get(t.ids.mandate).await;
    assert_eq!(
        v5.runnable_fixtures,
        vec![EarningsSession, WideSpreadSession, EarningsSessionT2]
    );
}
