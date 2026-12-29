//! The endpoint as a client meets it, over HTTP.

use axum::body::Body;
use axum::http::{Request, header};
use gage_store::Store;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

use super::*;

/// A hub's store with a token that it issued.
fn engine() -> (TempDir, Arc<Engine>, String) {
    let data = tempfile::tempdir().unwrap();
    let store = Store::open(data.path()).unwrap();
    let origin = gage_store::Origin::computer(Some("box"), None);
    let token = store.issue_token(&gage_store::hub_user(), origin).unwrap();
    (data, Arc::new(Engine::new(Arc::new(store))), token)
}

async fn send(engine: &Arc<Engine>, token: Option<&str>, message: &Value) -> (StatusCode, String) {
    let mut request = Request::post("/")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::USER_AGENT, "test/1")
        .header(header::ACCEPT, "application/json, text/event-stream");
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let request = request.body(Body::from(message.to_string())).unwrap();
    let response = service(Arc::clone(engine)).oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

async fn call(method: &str, params: Value) -> Value {
    let (_data, engine, token) = engine();
    let message = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let (status, body) = send(&engine, Some(&token), &message).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    serde_json::from_str(&body).unwrap()
}

#[tokio::test]
async fn every_request_must_carry_a_token_that_the_hub_issued() {
    let (_data, engine, _token) = engine();
    for method in ["initialize", "tools/list", "tools/call"] {
        let message = json!({"jsonrpc": "2.0", "id": 1, "method": method});
        for token in [None, Some("guessed")] {
            let (status, body) = send(&engine, token, &message).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method}");
            assert_eq!(body, LOG_IN);
        }
    }
}

#[tokio::test]
async fn the_server_says_what_it_is_for() {
    let reply = call(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "0"},
        }),
    )
    .await;
    assert_eq!(
        reply.pointer("/result/serverInfo/name"),
        Some(&json!("gage"))
    );
    let instructions = reply.pointer("/result/instructions").unwrap();
    assert!(instructions.as_str().unwrap().contains("`query`"));
}

#[tokio::test]
async fn query_is_the_one_tool_and_is_read_only_and_may_return_much() {
    let reply = call("tools/list", json!({})).await;
    let tools = reply.pointer("/result/tools").unwrap().as_array().unwrap();
    let [tool] = tools.as_slice() else {
        panic!("{tools:?}");
    };
    assert_eq!(tool.pointer("/name"), Some(&json!("query")));
    assert_eq!(
        tool.pointer("/annotations/readOnlyHint"),
        Some(&json!(true))
    );
    assert!(
        tool.pointer("/_meta/anthropic~1maxResultSizeChars")
            .is_some()
    );
}

#[tokio::test]
async fn query_runs_for_the_user_of_the_request() {
    let reply = call(
        "tools/call",
        json!({"name": "query", "arguments": {"sql": "SELECT count(*) AS n FROM session"}}),
    )
    .await;
    let text = reply.pointer("/result/content/0/text").unwrap();
    assert!(text.as_str().unwrap().contains("n: 0"), "{text}");
}
