use pgdesk_core::fake::FakeSource;
use pgdesk_core::*;
use std::time::{Duration, Instant};

const LONG: Duration = Duration::from_secs(30);
const LIMITS: Limits = Limits { max_rows: 10, max_bytes: 1_000 };

fn sql(text: &str) -> Command {
    Command::Sql { text: text.into(), limits: LIMITS }
}

#[tokio::test]
async fn dropping_a_request_frees_the_session() {
    let client = Client::new(FakeSource::default);
    drop(client.start(sql("demo slow"), LONG).unwrap());
    let started = Instant::now();
    assert!(client.call(sql("select 1"), LONG).await.is_ok());
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn cancel_handle_reports_the_real_outcome() {
    let client = Client::new(FakeSource::default);
    let pending = client.start(sql("demo slow"), LONG).unwrap();
    let handle = pending.cancel_handle();
    assert!(handle.cancel());
    assert_eq!(pending.wait().await, Err(DbError::Cancelled));
    assert!(!handle.cancel(), "끝난 요청은 취소할 수 없다");
}

#[tokio::test]
async fn new_request_reconnects_but_failed_ones_do_not_rerun() {
    let client = Client::new(FakeSource::default);
    let lost = client.start(sql("demo lost"), LONG).unwrap();
    let queued = client.start(sql("select 1"), LONG).unwrap();
    assert_eq!(lost.wait().await, Err(DbError::ConnectionLost));
    assert_eq!(queued.wait().await, Err(DbError::ConnectionLost));
    assert!(client.call(sql("select 1"), LONG).await.is_ok());
}

#[tokio::test]
async fn closed_client_cancels_running_and_refuses_new_work() {
    let client = Client::new(FakeSource::default);
    let running = client.start(sql("demo slow"), LONG).unwrap();
    client.close();
    assert_eq!(running.wait().await, Err(DbError::Cancelled));
    assert_eq!(client.call(sql("select 1"), LONG).await, Err(DbError::Cancelled));
}

#[tokio::test]
async fn timeout_must_be_in_range() {
    let client = Client::new(FakeSource::default);
    for timeout in [Duration::ZERO, Limits::HARD_MAX_TIMEOUT + Duration::from_millis(1)] {
        assert_eq!(
            client.call(Command::Tables, timeout).await.unwrap_err().code(),
            "invalid_request"
        );
    }
}
