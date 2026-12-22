use super::*;
use axum::{Router, extract::Path, http::HeaderMap, routing::get};
use serde_json::json;

/// A stand-in for Meta on a local port: it answers `/v1/{id}` and checks the bearer token.
async fn stand_in() -> String {
    let app = Router::new().route(
        "/v1/{id}",
        get(|Path(id): Path<String>, headers: HeaderMap| async move {
            let ok = headers
                .get("authorization")
                .is_some_and(|v| v == "Bearer page-token");
            if !ok {
                return (axum::http::StatusCode::UNAUTHORIZED, "no".to_owned());
            }
            if id == "big" {
                return (axum::http::StatusCode::OK, "x".repeat(2 * 1024 * 1024));
            }
            (
                axum::http::StatusCode::OK,
                json!({"id": id, "field_data": []}).to_string(),
            )
        })
        .post(
            |Path(id): Path<String>, headers: HeaderMap, body: axum::Json<Value>| async move {
                let ok = headers
                    .get("authorization")
                    .is_some_and(|v| v == "Bearer page-token");
                if !ok {
                    return (axum::http::StatusCode::UNAUTHORIZED, "no".to_owned());
                }
                (
                    axum::http::StatusCode::OK,
                    json!({"to": id, "echo": body.0}).to_string(),
                )
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://127.0.0.1:{port}/v1")
}

#[tokio::test]
async fn it_reads_json_with_the_token_in_a_header_and_refuses_odd_input() {
    let base = stand_in().await;
    let client = GraphClient::new(&base, "page-token").unwrap();
    let value = client
        .get("12345", &[("fields", "field_data")])
        .await
        .unwrap();
    assert_eq!(value["id"], "12345");
    // A wrong token is Meta's refusal, passed on as a status.
    let wrong = GraphClient::new(&base, "other").unwrap();
    assert_eq!(wrong.get("12345", &[]).await, Err(GraphError::Status(401)));
    // A path that could change the address is refused before anything is sent.
    assert_eq!(client.get("../x", &[]).await, Err(GraphError::Config));
    assert_eq!(client.get("a/b", &[]).await, Err(GraphError::Config));
    // An answer past the size limit is an error.
    assert_eq!(client.get("big", &[]).await, Err(GraphError::Body));
}

#[tokio::test]
async fn it_will_not_send_a_token_over_plain_http_to_another_host() {
    assert!(GraphClient::new("http://graph.example.invalid/v1", "t").is_err());
    assert!(GraphClient::new("ftp://127.0.0.1/v1", "t").is_err());
    assert!(GraphClient::new("https://graph.facebook.com/v21.0", "").is_err());
    assert!(GraphClient::new("https://graph.facebook.com/v21.0", "has space").is_err());
    assert!(GraphClient::new(DEFAULT_BASE, "token").is_ok());
}

#[tokio::test]
async fn an_unreachable_host_is_a_network_error_not_a_hang() {
    // Nothing listens on port 1.
    let client = GraphClient::new("http://127.0.0.1:1/v1", "t").unwrap();
    assert_eq!(client.get("1", &[]).await, Err(GraphError::Network));
}

#[tokio::test]
async fn a_post_sends_its_body_as_json_through_the_shared_trait() {
    let base = stand_in().await;
    let client = GraphClient::new(&base, "page-token").unwrap();
    let graph: &dyn Graph = &client;
    let body = json!({"messaging_product": "whatsapp", "text": "hi"});
    let got = graph
        .call(Method::Post, "12345", &[], Some(&body))
        .await
        .unwrap();
    assert_eq!(got["to"], "12345");
    assert_eq!(got["echo"], body);
}
