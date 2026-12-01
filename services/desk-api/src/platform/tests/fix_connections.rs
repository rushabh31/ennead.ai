//! Owner: ALP (fix wave). CA-04: the read-only Alpaca account probe behind a connection.
use super::*;
use crate::routes::connections::TEST_KEY_FILES;
use sqlx::PgPool;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY: &str = "PKTESTKEY";
const SECRET: &str = "test-secret";
const NOT_RESOLVABLE: &str = "Credential reference not resolvable in this local install.";

/// The key files this test's thread resolves.
fn install_keys(dir: &std::path::Path) {
    let (id, secret) = (dir.join("alpaca_key_id"), dir.join("alpaca_secret"));
    std::fs::write(&id, format!("{KEY}\n")).unwrap();
    std::fs::write(&secret, format!("{SECRET}\n")).unwrap();
    TEST_KEY_FILES.set(Some((id, secret)));
}

/// `/v1/connections/{alpaca}` with `endpoint` saved on it.
async fn alpaca(app: &TestApp, endpoint: &str) -> String {
    let (status, list) = app.get("/v1/connections").await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["items"][1]["broker"], "alpaca");
    let base = format!(
        "/v1/connections/{}",
        list["items"][1]["connection_id"].as_str().unwrap()
    );
    let draft = json!({"environment": "Paper", "alias": "Paper account",
                       "ref": "vault:broker/alpaca", "endpoint": endpoint});
    let (status, saved) = app.request(Method::PUT, &base, Some(draft), &[]).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    base
}

async fn venue(reply: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/account"))
        .and(header("apca-api-key-id", KEY))
        .and(header("apca-api-secret-key", SECRET))
        .respond_with(reply)
        .mount(&server)
        .await;
    server
}

fn account() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(
        json!({"id": "e6fe16f3-64a4-4921-8928-cadf02f92f98", "status": "ACTIVE", "currency": "USD"}),
    )
}

async fn test_of(app: &TestApp, base: &str) -> (StatusCode, Value) {
    app.request(Method::POST, &format!("{base}/test"), None, &[])
        .await
}

async fn requests(server: &MockServer) -> usize {
    server.received_requests().await.expect("recording").len()
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_missing_key_is_no_credential_and_nothing_is_called(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let server = venue(account()).await;
    let base = alpaca(&app, &server.uri()).await;
    let dir = tempfile::tempdir().unwrap();
    // No installed key at all, then a configured file that is absent, then an empty one.
    let absent = (dir.path().join("id"), dir.path().join("secret"));
    let empty = (dir.path().join("empty_id"), dir.path().join("empty_secret"));
    std::fs::write(&empty.0, "\n").unwrap();
    std::fs::write(&empty.1, "\n").unwrap();
    for files in [None, Some(absent), Some(empty)] {
        TEST_KEY_FILES.set(files);
        for (status, body) in [
            test_of(&app, &base).await,
            app.get(&format!("{base}/capabilities")).await,
        ] {
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], "NO_CREDENTIAL", "{body}");
            assert_eq!(body["message"], NOT_RESOLVABLE, "{body}");
        }
    }
    assert_eq!(requests(&server).await, 0);
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_installed_key_reads_the_paper_account(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let server = venue(account()).await;
    let base = alpaca(&app, &server.uri()).await;
    let dir = tempfile::tempdir().unwrap();
    install_keys(dir.path());

    let (status, result) = test_of(&app, &base).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["checks"][0]["name"], "read_account");
    assert!(!result.to_string().contains(SECRET), "{result}");
    let (status, caps) = app.get(&format!("{base}/capabilities")).await;
    assert_eq!(status, StatusCode::OK, "{caps}");
    assert_eq!(caps["broker"], "alpaca");
    assert_eq!(caps["environment"], "paper");

    let received = server.received_requests().await.unwrap();
    assert_eq!(received.len(), 2);
    assert!(received
        .iter()
        .all(|r| r.method.as_str() == "GET" && r.url.path() == "/v2/account"));
}

#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn a_rejected_key_fails_the_check(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let refusal = ResponseTemplate::new(401)
        .set_body_json(json!({"code": 40110000, "message": "request is not authorized"}));
    let server = venue(refusal).await;
    let base = alpaca(&app, &server.uri()).await;
    let dir = tempfile::tempdir().unwrap();
    install_keys(dir.path());

    let (status, result) = test_of(&app, &base).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["ok"], false, "{result}");
    assert_eq!(result["checks"][0]["ok"], false, "{result}");
    assert!(!result.to_string().contains(SECRET), "{result}");
    let (status, body) = app.get(&format!("{base}/capabilities")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "NO_CREDENTIAL", "{body}");
}

/// The key goes to the paper host only: refused before any connection is made.
#[sqlx::test(migrator = "storage::MIGRATOR")]
async fn the_key_is_never_sent_to_another_host(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let dir = tempfile::tempdir().unwrap();
    install_keys(dir.path());
    for endpoint in [
        "https://api.alpaca.markets",
        "https://paper-api.alpaca.markets.example.invalid",
        "http://paper-api.alpaca.markets",
    ] {
        let base = alpaca(&app, endpoint).await;
        let (status, result) = test_of(&app, &base).await;
        assert_eq!(status, StatusCode::OK, "{endpoint}: {result}");
        assert_eq!(result["ok"], false, "{endpoint}: {result}");
        assert!(
            result.to_string().contains("refusing Alpaca url"),
            "{endpoint}: {result}"
        );
        let (status, body) = app.get(&format!("{base}/capabilities")).await;
        assert_eq!(status, StatusCode::CONFLICT, "{endpoint}: {body}");
        assert_eq!(body["code"], "CONFLICT", "{endpoint}: {body}");
    }
}
