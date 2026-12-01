use super::*;
use sqlx::PgPool;

const PREFS: &str = "/v1/workspace/preferences";

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn preferences_round_trip_and_watchlist_is_silent(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (status, mut body) = app.get(PREFS).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // CONTRACT ISSUE: `theme` (BE-GUARDS) is not in the Preferences schema or example yet.
    assert_eq!(body["theme"], "light");
    let mut contract = body.clone();
    contract.as_object_mut().unwrap().remove("theme");
    assert_example(&contract, &example("getPreferences"), "getPreferences");
    body["watchlist"] = json!(["KITE"]);
    let (status, saved) = app
        .request(Method::PUT, PREFS, Some(body.clone()), &[])
        .await;
    assert_eq!((status, &saved), (StatusCode::OK, &body));
    assert!(activity_messages(&app).await.is_empty());
    body["density"] = json!("Compact");
    app.request(Method::PUT, PREFS, Some(body.clone()), &[])
        .await;
    assert_eq!(
        activity_messages(&app).await,
        ["Workspace preferences updated"]
    );
    assert_eq!(app.get(PREFS).await.1, body);
    body["workspace_name"] = json!("   ");
    let (status, err) = app
        .request(Method::PUT, PREFS, Some(body.clone()), &[])
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(err["message"], "Enter a workspace name.");
    body["workspace_name"] = json!("Desk");
    body["timezone"] = json!("Mars/Olympus");
    let (status, _) = app.request(Method::PUT, PREFS, Some(body), &[]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn activity_pages_newest_first_and_exports_per_tenant(pool: PgPool) {
    let app = TestApp::new(pool).await;
    owner_sql(
        &app,
        "INSERT INTO desk.activity (tenant_id, occurred_at, kind, message)
         VALUES ($1, '2026-11-20T15:10:00Z', 'Research', 'KITE proposal ready for review')",
    )
    .await;
    let (status, body) = app.get("/v1/activity").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // CONTRACT ISSUE: `total` (BE-GUARDS) is not in the ActivityPage schema or example yet.
    assert_eq!(body["total"], 1);
    let mut contract = body.clone();
    contract.as_object_mut().unwrap().remove("total");
    assert_example(&contract, &example("listActivity"), "listActivity");
    owner_sql(
        &app,
        "INSERT INTO desk.activity (tenant_id, occurred_at, kind, message)
         VALUES ($1, '2026-11-20T15:12:00Z', 'Risk', 'newer'),
                ($1, '2026-11-20T15:11:00Z', 'Risk', 'middle')",
    )
    .await;
    let (_, first) = app.get("/v1/activity?limit=2").await;
    assert_eq!(first["total"], 3);
    assert_eq!(first["items"][0]["message"], "newer");
    assert_eq!(first["items"][1]["message"], "middle");
    let cursor = first["next_cursor"].as_str().unwrap();
    let (_, second) = app
        .get(&format!("/v1/activity?limit=2&cursor={cursor}"))
        .await;
    assert_eq!(
        second["items"][0]["message"],
        "KITE proposal ready for review"
    );
    assert_eq!(second["next_cursor"], Value::Null);
    for bad in ["/v1/activity?limit=0", "/v1/activity?cursor=abc"] {
        assert_eq!(
            app.get(bad).await.0,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{bad}"
        );
    }
    let auth = format!("Bearer {}", app.seeded.token);
    let res = app
        .send(
            Method::GET,
            "/v1/activity/export",
            None,
            &[("authorization", &auth)],
        )
        .await;
    assert_eq!(
        res.headers()["content-disposition"],
        "attachment; filename=\"vector-activity.json\""
    );
    let (_, all) = TestApp::read(res).await;
    assert_eq!(all.as_array().unwrap().len(), 3);
    assert_eq!(
        all[2],
        json!({"message": "KITE proposal ready for review", "time": "2026-11-20T15:10:00Z", "kind": "Research"})
    );
    let other = other_tenant(&app).await;
    for path in ["/v1/activity", "/v1/activity/export"] {
        let (status, body) = as_token(&app, &other.token, Method::GET, path, None, &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!body.to_string().contains("KITE proposal"), "{body}");
    }
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn preferences_theme_defaults_to_light_and_round_trips(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let (_, mut body) = app.get(PREFS).await;
    assert_eq!(body["theme"], "light");
    body["theme"] = json!("dark");
    let (status, saved) = app
        .request(Method::PUT, PREFS, Some(body.clone()), &[])
        .await;
    assert_eq!((status, &saved), (StatusCode::OK, &body));
    assert_eq!(app.get(PREFS).await.1["theme"], "dark");
    // A full body without the theme means the default.
    body.as_object_mut().unwrap().remove("theme");
    let (status, saved) = app
        .request(Method::PUT, PREFS, Some(body.clone()), &[])
        .await;
    assert_eq!((status, &saved["theme"]), (StatusCode::OK, &json!("light")));
    body["theme"] = json!("sepia");
    let (status, err) = app.request(Method::PUT, PREFS, Some(body), &[]).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(err["message"], "Choose the light or dark theme.");
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn activity_accepts_the_live_kinds(pool: PgPool) {
    let app = TestApp::new(pool).await;
    owner_sql(
        &app,
        "INSERT INTO desk.activity (tenant_id, occurred_at, kind, message)
         VALUES ($1, '2026-11-20T15:10:00Z', 'Live', 'Live · Authority revoked'),
                ($1, '2026-11-20T15:11:00Z', 'Live trace', 'R-2001 · Live order sent')",
    )
    .await;
    let (status, body) = app.get("/v1/activity").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 2);
    assert_eq!(body["items"][0]["kind"], "Live trace");
    assert_eq!(body["items"][1]["kind"], "Live");
    let refused = sqlx::query(
        "INSERT INTO desk.activity (tenant_id, occurred_at, kind, message)
         VALUES ($1, now(), 'Gossip', 'x')",
    )
    .bind(app.seeded.ids.tenant.as_uuid())
    .execute(&app.pool)
    .await
    .unwrap_err();
    assert!(
        refused.to_string().contains("activity_kind_check"),
        "{refused}"
    );
}
