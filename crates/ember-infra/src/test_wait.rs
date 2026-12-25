//! A limit for each wait of a test, so that a test that would hang fails and
//! says what it waited for. Tests of this crate and of `ember-api` include this
//! file.
#![allow(dead_code)]

use std::future::Future;
use std::time::Duration;

use ember_domain::DomainError;

/// Far more than any of these waits takes, also on a busy machine. It only
/// ends a test that would not end.
pub(crate) const LIMIT: Duration = Duration::from_secs(120);

/// The outcome of `work`, which the test calls `what`. Fails after [`LIMIT`].
pub(crate) async fn within<F: Future>(what: &str, work: F) -> F::Output {
    match tokio::time::timeout(LIMIT, work).await {
        Ok(done) => done,
        Err(_) => panic!("gave up after {LIMIT:?}, waiting for {what}"),
    }
}

/// Makes `attempt` again for as long as it is [`DomainError::Busy`], at most for
/// [`LIMIT`] in all.
pub(crate) async fn while_busy<T, F>(
    what: &str,
    attempt: impl FnMut() -> F,
) -> Result<T, DomainError>
where
    F: Future<Output = Result<T, DomainError>>,
{
    again(what, |err| matches!(err, DomainError::Busy(_)), attempt).await
}

/// The same for a single transaction, which reports that it lost as
/// [`DomainError::Conflict`].
pub(crate) async fn while_lost<T, F>(
    what: &str,
    attempt: impl FnMut() -> F,
) -> Result<T, DomainError>
where
    F: Future<Output = Result<T, DomainError>>,
{
    again(what, |err| matches!(err, DomainError::Conflict(_)), attempt).await
}

async fn again<T, F>(
    what: &str,
    lost: fn(&DomainError) -> bool,
    mut attempt: impl FnMut() -> F,
) -> Result<T, DomainError>
where
    F: Future<Output = Result<T, DomainError>>,
{
    within(what, async {
        loop {
            match attempt().await {
                Err(err) if lost(&err) => tokio::task::yield_now().await,
                done => return done,
            }
        }
    })
    .await
}
