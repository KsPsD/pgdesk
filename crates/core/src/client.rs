use crate::{Command, DataSource, DbError, Event, Limits, Output, RequestId, Session};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::oneshot;

type Reply = Result<Output, DbError>;
type Waiting = Mutex<HashMap<RequestId, oneshot::Sender<Reply>>>;
type Connect = Box<dyn Fn(Box<dyn Fn(Event) + Send>) -> Session + Send + Sync>;

/// [`Session`] 을 비동기로 쓰는 창구.
///
/// 연결을 잃으면 **다음 새 요청**에서 새로 연결한다. 실패한 요청을 다시 실행하지는 않는다.
pub struct Client {
    connect: Connect,
    waiting: Arc<Waiting>,
    state: Mutex<State>,
}

struct State {
    live: Option<Live>,
    last_id: RequestId,
    closed: bool,
}

struct Live {
    session: Arc<Session>,
    broken: Arc<AtomicBool>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Client {
    /// `source` 는 막히지 않아야 한다. 실제 접속은 [`DataSource`] 의 첫 호출에서 한다.
    pub fn new<S: DataSource>(source: impl Fn() -> S + Send + Sync + 'static) -> Self {
        Self {
            connect: Box::new(move |on_event| Session::spawn(source(), on_event)),
            waiting: Arc::default(),
            state: Mutex::new(State { live: None, last_id: 0, closed: false }),
        }
    }

    /// 요청을 보낸다. 돌려받은 [`Pending`] 을 버리면 요청도 취소된다.
    pub fn start(&self, command: Command, timeout: Duration) -> Result<Pending, DbError> {
        if timeout.is_zero() || timeout > Limits::HARD_MAX_TIMEOUT {
            return Err(DbError::InvalidRequest("제한 시간이 허용 범위를 벗어났습니다".into()));
        }
        let mut state = lock(&self.state);
        if state.closed {
            return Err(DbError::Cancelled);
        }
        if state.live.as_ref().is_some_and(|l| l.broken.load(Ordering::SeqCst)) {
            state.live = None;
        }
        let session = Arc::clone(&state.live.get_or_insert_with(|| self.open()).session);
        state.last_id += 1;
        let id = state.last_id;
        let (tx, reply) = oneshot::channel();
        lock(&self.waiting).insert(id, tx);
        session.submit(id, command, timeout);
        Ok(Pending { cancel: CancelHandle { session, id }, reply })
    }

    pub async fn call(&self, command: Command, timeout: Duration) -> Reply {
        self.start(command, timeout)?.wait().await
    }

    /// 진행 중인 요청을 모두 취소하고 새 요청을 받지 않는다.
    pub fn close(&self) {
        let mut state = lock(&self.state);
        state.closed = true;
        if let Some(live) = &state.live {
            live.session.cancel_all();
        }
    }

    fn open(&self) -> Live {
        let broken = Arc::new(AtomicBool::new(false));
        let (flag, waiting) = (Arc::clone(&broken), Arc::clone(&self.waiting));
        let session = (self.connect)(Box::new(move |event| {
            if matches!(event.result, Err(DbError::ConnectionLost | DbError::Internal)) {
                flag.store(true, Ordering::SeqCst);
            }
            if let Some(tx) = lock(&waiting).remove(&event.id) {
                let _ = tx.send(event.result);
            }
        }));
        Live { session: Arc::new(session), broken }
    }
}

#[derive(Clone)]
pub struct CancelHandle {
    session: Arc<Session>,
    id: RequestId,
}

impl CancelHandle {
    /// 취소를 요청한다. 정말 취소됐는지는 [`Pending::wait`] 의 결과로만 안다.
    pub fn cancel(&self) -> bool {
        self.session.cancel(self.id)
    }
}

pub struct Pending {
    cancel: CancelHandle,
    reply: oneshot::Receiver<Reply>,
}

impl Pending {
    pub fn cancel_handle(&self) -> CancelHandle {
        self.cancel.clone()
    }

    pub async fn wait(mut self) -> Reply {
        (&mut self.reply).await.unwrap_or(Err(DbError::Internal))
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
