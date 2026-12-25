use ember_domain::DomainError;

use crate::test_wait::{LIMIT, while_busy, within};

#[tokio::test(start_paused = true)]
#[should_panic(expected = "waiting for an answer that never comes")]
async fn a_wait_ends_and_says_what_it_waited_for() {
    within("an answer that never comes", std::future::pending::<()>()).await;
}

#[tokio::test(start_paused = true)]
#[should_panic(expected = "waiting for a store that stays busy")]
async fn a_retry_has_a_limit_over_all_its_attempts() {
    let _ = while_busy("a store that stays busy", || async {
        // Each attempt is far shorter than the limit.
        tokio::time::sleep(LIMIT / 100).await;
        Err::<(), _>(DomainError::Busy("busy".into()))
    })
    .await;
}
