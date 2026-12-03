use super::*;
use sqlx::PgPool;

async fn tiles(app: &TestApp) -> Value {
    let (status, body) = app.get("/v1/connections").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn list_matches_the_example(pool: PgPool) {
    let app = TestApp::new(pool).await;
    assert_example(
        &tiles(&app).await,
        &example("listConnections"),
        "listConnections",
    );
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn drafts_are_saved_but_enable_nothing(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let list = tiles(&app).await;
    let path = |i: usize| {
        format!(
            "/v1/connections/{}",
            list["items"][i]["connection_id"].as_str().unwrap()
        )
    };
    let draft = json!({"environment": "Live", "alias": "Trading account",
                       "ref": "vault:broker/alpaca", "endpoint": "https://paper-api.alpaca.markets"});
    for (field, value) in [
        ("ref", "sk-raw-key"),
        ("alias", " "),
        ("endpoint", "ftp://x"),
        ("environment", "Demo"),
    ] {
        let mut bad = draft.clone();
        bad[field] = json!(value);
        let (status, _) = app.request(Method::PUT, &path(1), Some(bad), &[]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{field}");
    }
    let (status, saved) = app
        .request(Method::PUT, &path(1), Some(draft.clone()), &[])
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["status_label"], "Draft configured");
    assert_eq!(saved["execution_label"], "Design preview");
    assert_eq!(saved["environment"], "paper");
    assert_eq!(saved["support_status"], "proposed");
    assert_eq!(saved["draft"], draft);
    assert_eq!(
        activity_messages(&app).await,
        ["Alpaca · Setup draft saved"]
    );
    let (status, _) = app.request(Method::PUT, &path(0), Some(draft), &[]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // The paper Alpaca connection has no key in this install: refused before any venue call.
    for (method, tail) in [(Method::POST, "test"), (Method::GET, "capabilities")] {
        let (status, body) = app
            .request(method, &format!("{}/{tail}", path(1)), None, &[])
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{tail}: {body}");
        assert_eq!(body["code"], "NO_CREDENTIAL", "{tail}: {body}");
        assert_eq!(
            body["message"], "Credential reference not resolvable in this local install.",
            "{tail}"
        );
    }
    for (i, ok) in [(0, true), (2, false)] {
        let (status, result) = app
            .request(Method::POST, &format!("{}/test", path(i)), None, &[])
            .await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["ok"], ok, "{result}");
        assert!(result["tested_at"].is_string());
        if !ok {
            assert!(result
                .to_string()
                .contains("Credential reference not resolvable in this local install."));
        }
    }
    for (i, broker) in [(0, "simulator"), (2, "robinhood_mcp")] {
        let (status, caps) = app.get(&format!("{}/capabilities", path(i))).await;
        assert_eq!(status, StatusCode::OK, "{caps}");
        assert_eq!(caps["broker"], broker);
        assert_eq!(caps["environment"], list["items"][i]["environment"]);
    }
    let orders: i64 = sqlx::query_scalar("SELECT count(*) FROM desk.order_intent")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(orders, 0);

    let other = other_tenant(&app).await;
    for (method, path) in [
        (Method::PUT, path(1)),
        (Method::GET, format!("{}/capabilities", path(1))),
        (Method::POST, format!("{}/test", path(1))),
    ] {
        let body = (method == Method::PUT).then(|| {
            json!({"environment": "Paper", "alias": "a", "ref": "vault:x", "endpoint": "https://x.test"})
        });
        let (status, body) = as_token(&app, &other.token, method.clone(), &path, body, &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}: {body}");
    }
}

/// FIX3-NEWS: the list is per book. After live-access step 1 the live book's request returns the
/// live Alpaca connection (and only it); the paper book's request keeps its three tiles. The
/// live connection's market universe reads and saves; PUT on it stays refused (step 1 writes it).
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn platform_connections_are_listed_per_book(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (status, step) = app
        .request(
            Method::PUT,
            "/v1/live-access/broker",
            Some(json!({"broker": "Alpaca", "alias": "Main", "ref": "vault:alpaca-live"})),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{step}");
    let paper = tiles(&app).await;
    let brokers: Vec<&str> = paper["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["broker"].as_str().unwrap())
        .collect();
    assert_eq!(brokers, ["simulator", "alpaca", "robinhood_mcp"]);
    let (_, explicit) = app.get("/v1/connections?environment=paper").await;
    assert_eq!(explicit, paper);
    let (status, live) = app.get("/v1/connections?environment=live").await;
    assert_eq!(status, StatusCode::OK, "{live}");
    let items = live["items"].as_array().unwrap();
    let brokers: Vec<&str> = items
        .iter()
        .map(|c| c["broker"].as_str().unwrap())
        .collect();
    assert_eq!(brokers, ["alpaca", "robinhood_mcp"], "{live}");
    assert!(items.iter().all(|c| c["environment"] == "live"), "{live}");
    assert_ne!(
        items[0]["connection_id"],
        paper["items"][1]["connection_id"]
    );
    let id = items[0]["connection_id"].as_str().unwrap();
    assert!(!serde_json::to_string(&live)
        .unwrap()
        .contains("vault:alpaca-live"));
    let universe = format!("/v1/connections/{id}/market-universe");
    let (status, saved) = app
        .request(
            Method::PUT,
            &universe,
            Some(json!({"symbols": ["AAPL"]})),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (status, read) = app.get(&universe).await;
    assert_eq!(
        (status, &read["symbols"]),
        (StatusCode::OK, &json!(["AAPL"]))
    );
    assert_eq!(saved["pinned"], json!(["AAPL"]), "{saved}");
    // A crew (discovery) row is in `symbols` but never in `pinned`.
    sqlx::query(
        "INSERT INTO desk.market_universe (tenant_id, connection_id, symbol, origin)
         VALUES ($1, $2::uuid, 'NVDA', 'discovery')",
    )
    .bind(app.seeded.ids.tenant.as_uuid())
    .bind(id)
    .execute(&app.pool)
    .await
    .unwrap();
    let (_, read) = app.get(&universe).await;
    assert_eq!(
        (&read["symbols"], &read["pinned"]),
        (&json!(["AAPL", "NVDA"]), &json!(["AAPL"])),
        "{read}"
    );
    let draft = json!({"environment": "Live", "alias": "x", "ref": "vault:x",
                       "endpoint": "https://api.alpaca.markets"});
    let (status, _) = app
        .request(
            Method::PUT,
            &format!("/v1/connections/{id}"),
            Some(draft),
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}
