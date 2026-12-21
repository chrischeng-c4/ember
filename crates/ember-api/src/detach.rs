//! Every request runs in a task of its own.

use std::time::Duration;

use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tracing::instrument::{Instrument, WithSubscriber};

/// No request runs for longer. It is beyond the longest transaction of the
/// database, so ending one here leaves no lock behind.
const LIMIT: Duration = Duration::from_secs(600);

/// Runs the rest of the request in its own task. The server drops the future of
/// a request when its caller leaves; a transaction dropped with it would keep
/// its locks until it times out. So the handler runs to its end either way. A
/// body that the caller did not finish sending fails to read, which ends it.
pub(crate) async fn detached(request: Request, next: Next) -> Response {
    let work = tokio::time::timeout(LIMIT, next.run(request))
        .in_current_span()
        .with_current_subscriber();
    match tokio::spawn(work).await {
        Ok(Ok(response)) => response,
        Ok(Err(_)) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        // The task panicked; the panic hook has reported it.
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::Router;
    use axum::body::{Body, Bytes, to_bytes};
    use axum::middleware::from_fn;
    use axum::routing::{get, post};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::Notify;
    use tower::ServiceExt;

    use super::*;
    use crate::test_log::Log;

    fn app(routes: Router) -> Router {
        routes.layer(from_fn(detached))
    }

    fn request(uri: &str, body: Body) -> Request {
        Request::post(uri).body(body).unwrap()
    }

    #[tokio::test]
    async fn a_panic_is_answered_with_500() {
        async fn panics() {
            panic!("boom");
        }
        let reply = app(Router::new().route("/", post(panics)))
            .oneshot(request("/", Body::empty()))
            .await
            .unwrap();
        assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test(start_paused = true)]
    async fn a_handler_that_does_not_end_is_stopped_after_the_limit() {
        let stuck = Router::new().route("/", post(std::future::pending::<()>));
        let sent = tokio::time::Instant::now();
        let reply = app(stuck)
            .oneshot(request("/", Body::empty()))
            .await
            .unwrap();
        assert_eq!(reply.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(sent.elapsed() >= LIMIT);
    }

    #[tokio::test]
    async fn the_handler_keeps_the_span_of_the_request() {
        let log = Log::default();
        let _guard = log.install();
        let span = tracing::info_span!("request");
        let expected = span.id().expect("span");
        async {
            let routes = Router::new().route(
                "/",
                get(|| async { format!("{:?}", tracing::Span::current().id()) }),
            );
            let reply = app(routes)
                .oneshot(Request::get("/").body(Body::empty()).unwrap())
                .await
                .unwrap();
            let text = to_bytes(reply.into_body(), 100).await.unwrap();
            assert_eq!(text, format!("{:?}", Some(expected)).as_bytes());
        }
        .instrument(span)
        .await;
    }

    #[tokio::test]
    async fn bodies_stream_both_ways() {
        let echo = Router::new().route("/", post(|body: Body| async move { body }));
        let large = vec![7u8; 8 * 1024 * 1024];
        let reply = app(echo)
            .oneshot(request("/", Body::from(large.clone())))
            .await
            .unwrap();
        let back = to_bytes(reply.into_body(), usize::MAX).await.unwrap();
        assert!(back == large);
    }

    /// Says when the handler is over, however it ends.
    struct Over(Arc<Notify>);

    impl Drop for Over {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }

    #[tokio::test]
    async fn a_handler_ends_when_the_caller_leaves_in_the_middle_of_the_body() {
        let (started, over) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let outcome = Arc::new(Mutex::new(None));
        let handler = {
            let (started, over, outcome) = (started.clone(), over.clone(), outcome.clone());
            move |request: Request| async move {
                let _over = Over(over);
                started.notify_one();
                let read = to_bytes(request.into_body(), 1000).await;
                *outcome.lock().unwrap() = Some(read.map(|b: Bytes| b.len()).is_ok());
            }
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let routes = app(Router::new().route("/", post(handler)));
        let server = tokio::spawn(async move { axum::serve(listener, routes).await });
        let mut caller = TcpStream::connect(address).await.unwrap();
        caller
            .write_all(b"POST / HTTP/1.1\r\nhost: a\r\ncontent-length: 100\r\n\r\nhalf")
            .await
            .unwrap();
        started.notified().await;
        caller.shutdown().await.unwrap();
        let _ = caller.read_to_end(&mut Vec::new()).await;
        tokio::time::timeout(Duration::from_secs(5), over.notified())
            .await
            .expect("the handler does not end");
        assert_eq!(*outcome.lock().unwrap(), Some(false));
        server.abort();
    }
}
