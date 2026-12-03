//! Overnight-paper design 8 (slice N-C, frozen by N-P0): the worker's daily read of corporate-action
//! announcements for held and watched symbols (`brokers::alpaca_corporate_actions`, GET only) into
//! `desk.corporate_action` / `desk.corporate_action_read` (`storage::corporate_actions`). Paper
//! only; nothing here places an order. The Alpaca path was never exercised against the real service.
//!
//! A refused or malformed read stores nothing, so the entry gate refuses every overnight entry in
//! those symbols that day (an unread source fails closed). Scheduling the daily read is not in this
//! slice: nothing calls `read_once` yet.
use chrono::{DateTime, NaiveDate, Utc};
use domain::ids::{ConnectionId, TenantId};
use sqlx::PgPool;

/// What one read stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReadReport {
    pub symbols_read: usize,
    pub actions_stored: u64,
}

/// Reads the actions of `symbols` with an ex-date in `[now's New York date, through]` and stores
/// the read and its actions in one transaction. A refused or malformed read stores nothing.
pub async fn read_once(
    pool: &PgPool,
    data: &brokers::alpaca_data::AlpacaDataClient,
    tenant: TenantId,
    connection: ConnectionId,
    symbols: &[String],
    now: DateTime<Utc>,
    through: NaiveDate,
) -> anyhow::Result<ReadReport> {
    let symbols: Vec<String> = symbols
        .iter()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    if symbols.is_empty() {
        return Ok(ReadReport::default());
    }
    let today = now
        .with_timezone(&domain::live::us_eastern_offset(now.date_naive()))
        .date_naive();
    if through < today {
        anyhow::bail!("corporate-action read through {through} is before {today}");
    }
    let actions =
        brokers::alpaca_corporate_actions::corporate_actions(data, &symbols, today, through)
            .await?;
    let mut tx = storage::tx::scoped(pool, tenant).await?;
    let actions_stored =
        storage::corporate_actions::record_read(&mut tx, connection, &symbols, now, &actions)
            .await?;
    tx.commit().await?;
    Ok(ReadReport {
        symbols_read: symbols.len(),
        actions_stored,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use brokers::alpaca_data::{AlpacaDataClient, AlpacaDataConfig, AlpacaDataVenue};
    use domain::enums::GateCode;
    use domain::time::FixedClock;
    use serde_json::json;
    use std::sync::Arc;
    use storage::testkit::{role_pool, seeded};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn client(data: &MockServer) -> AlpacaDataClient {
        AlpacaDataClient::new(
            AlpacaDataConfig {
                data_url: data.uri(),
                trading_url: data.uri(),
                allow_loopback_for_tests: true,
                ..AlpacaDataConfig::new(AlpacaDataVenue::Paper, "PK".into(), "s".into())
            },
            Arc::new(FixedClock("2026-12-03T15:00:00Z".parse().unwrap())),
        )
        .unwrap()
    }

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    #[sqlx::test(migrator = "storage::MIGRATOR")]
    async fn a_read_is_stored_and_a_refused_read_stores_nothing(owner: PgPool) {
        let t = seeded(&owner).await;
        let pool = role_pool(&owner, "desk_worker").await;
        let connection = t.ids.connections[1];
        let now: DateTime<Utc> = "2026-12-03T15:00:00Z".parse().unwrap();
        let gate = |symbol: &'static str, today: &'static str| {
            let pool = pool.clone();
            async move {
                let mut tx = storage::tx::scoped_read(&pool, t.ids.tenant).await.unwrap();
                storage::corporate_actions::entry_gate(
                    &mut tx,
                    connection,
                    symbol,
                    d(today),
                    d("2026-12-20"),
                )
                .await
                .unwrap()
            }
        };

        let ok = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/corporate-actions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "corporate_actions": {"cash_dividends": [
                    {"symbol": "AAPL", "rate": 0.26, "ex_date": "2026-12-10"}
                ]},
                "next_page_token": null
            })))
            .expect(1)
            .mount(&ok)
            .await;
        let symbols = ["SPY".to_string(), "AAPL".to_string(), "SPY".to_string()];
        let report = read_once(
            &pool,
            &client(&ok),
            t.ids.tenant,
            connection,
            &symbols,
            now,
            d("2026-12-20"),
        )
        .await
        .unwrap();
        assert_eq!(
            report,
            ReadReport {
                symbols_read: 2,
                actions_stored: 1
            }
        );
        assert_eq!(gate("SPY", "2026-12-03").await, None);
        assert_eq!(
            gate("AAPL", "2026-12-03").await,
            Some(GateCode::CorporateAction)
        );

        // The next day the venue refuses: nothing is stored and the gate fails closed.
        let refused = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/corporate-actions"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&refused)
            .await;
        let next = now + chrono::Duration::days(1);
        assert!(read_once(
            &pool,
            &client(&refused),
            t.ids.tenant,
            connection,
            &symbols,
            next,
            d("2026-12-20"),
        )
        .await
        .is_err());
        assert_eq!(
            gate("SPY", "2026-12-04").await,
            Some(GateCode::CorporateAction)
        );
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.corporate_action_read")
            .fetch_one(&owner)
            .await
            .unwrap();
        assert_eq!(rows, 2, "only the first day's two reads");
    }
}
