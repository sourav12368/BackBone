//! The way code talks to Meta's Graph API without knowing how the request travels. A plugin
//! (WhatsApp sends, lead reads) holds a `&dyn Graph`; the app supplies one that makes real
//! HTTPS calls once the page token is configured, and tests use [`StandIn`].
use serde_json::Value;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphError {
    /// The address, path or token cannot be used.
    Config,
    /// Meta could not be reached, or did not answer in time.
    Network,
    /// Meta answered with this status.
    Status(u16),
    /// The answer was too large or was not JSON.
    Body,
}

pub type GraphFuture<'a> = Pin<Box<dyn Future<Output = Result<Value, GraphError>> + Send + 'a>>;

/// One authenticated call. `path` is one Graph object id or edge name (letters, digits and
/// `_` only, so it cannot change the address); `query` is percent-encoded by the transport;
/// `body` is sent as JSON with a POST. The token is the transport's own and never appears
/// in a path or query. A non-2xx answer is [`GraphError::Status`].
pub trait Graph: Send + Sync {
    fn call<'a>(
        &'a self,
        method: Method,
        path: &'a str,
        query: &'a [(&'a str, &'a str)],
        body: Option<&'a Value>,
    ) -> GraphFuture<'a>;
}

/// What a [`StandIn`] was asked.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub method: Method,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub body: Option<Value>,
}

/// A stand-in for Meta: answers with the replies it was given, in order, and records every
/// call. With no reply left it answers [`GraphError::Network`], like an unreachable Meta.
#[derive(Default)]
pub struct StandIn {
    replies: Mutex<VecDeque<Result<Value, GraphError>>>,
    calls: Mutex<Vec<Call>>,
}

impl StandIn {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue the answer to the next call.
    pub fn reply(&self, answer: Result<Value, GraphError>) -> &Self {
        if let Ok(mut replies) = self.replies.lock() {
            replies.push_back(answer);
        }
        self
    }

    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().map(|c| c.clone()).unwrap_or_default()
    }
}

impl Graph for StandIn {
    fn call<'a>(
        &'a self,
        method: Method,
        path: &'a str,
        query: &'a [(&'a str, &'a str)],
        body: Option<&'a Value>,
    ) -> GraphFuture<'a> {
        Box::pin(async move {
            if let Ok(mut calls) = self.calls.lock() {
                calls.push(Call {
                    method,
                    path: path.to_owned(),
                    query: query
                        .iter()
                        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                        .collect(),
                    body: body.cloned(),
                });
            }
            self.replies
                .lock()
                .ok()
                .and_then(|mut r| r.pop_front())
                .unwrap_or(Err(GraphError::Network))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn the_stand_in_answers_in_order_and_records_what_it_was_asked() {
        let graph = StandIn::new();
        graph
            .reply(Ok(json!({"id": "1"})))
            .reply(Err(GraphError::Status(400)));
        let body = json!({"messaging_product": "whatsapp"});
        let first = graph
            .call(Method::Post, "123_messages", &[("a", "b")], Some(&body))
            .await;
        assert_eq!(first, Ok(json!({"id": "1"})));
        assert_eq!(
            graph.call(Method::Get, "x", &[], None).await,
            Err(GraphError::Status(400))
        );
        // Nothing queued: Meta is unreachable.
        assert_eq!(
            graph.call(Method::Get, "x", &[], None).await,
            Err(GraphError::Network)
        );
        let calls = graph.calls();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].method, Method::Post);
        assert_eq!(calls[0].body.as_ref(), Some(&body));
        assert_eq!(calls[0].query, vec![("a".to_owned(), "b".to_owned())]);
    }
}
