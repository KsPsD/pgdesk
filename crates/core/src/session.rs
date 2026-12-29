use crate::{BrowseRequest, DataSource, DbError, Limits, OpContext, Page, SqlOutcome, TableInfo};
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

pub type RequestId = u64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Tables,
    Browse(BrowseRequest),
    Sql { text: String, limits: Limits },
    CanWrite,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    Tables(Vec<TableInfo>),
    Page(Page),
    Sql(SqlOutcome),
    CanWrite(bool),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub id: RequestId,
    pub result: Result<Output, DbError>,
}

struct Job {
    id: RequestId,
    command: Command,
    timeout: Duration,
    cancel: Arc<AtomicBool>,
}

type Active = Arc<Mutex<HashMap<RequestId, Arc<AtomicBool>>>>;

/// 연결 하나를 맡는 작업 스레드. 요청은 순서대로 처리하고 모든 요청에 결과를 정확히 한 번 보낸다.
pub struct Session {
    jobs: Sender<Job>,
    active: Active,
}

impl Session {
    pub fn spawn(mut source: impl DataSource, on_event: impl Fn(Event) + Send + 'static) -> Self {
        let (jobs, inbox) = channel::<Job>();
        let active = Active::default();
        let running = Arc::clone(&active);
        thread::spawn(move || {
            let mut broken = false;
            for job in inbox {
                let ctx = OpContext {
                    cancel: Arc::clone(&job.cancel),
                    deadline: Instant::now() + job.timeout,
                };
                let result = if broken {
                    Err(DbError::ConnectionLost)
                } else {
                    // 원본이 패닉해도 요청한 쪽이 영원히 기다리지 않게 한다.
                    catch_unwind(AssertUnwindSafe(|| run(&mut source, &job.command, &ctx)))
                        .unwrap_or_else(|_| {
                            broken = true;
                            Err(DbError::Internal)
                        })
                };
                broken |= result == Err(DbError::ConnectionLost);
                running.lock().unwrap_or_else(PoisonError::into_inner).remove(&job.id);
                on_event(Event { id: job.id, result });
            }
        });
        Self { jobs, active }
    }

    /// `id` 는 이 세션에서 한 번만 써야 한다. 제한 시간은 실행을 시작할 때부터 잰다.
    /// SSH 로 새로 접속해야 하면 그 시간은 따로 준다.
    pub fn submit(&self, id: RequestId, command: Command, timeout: Duration) {
        let cancel = Arc::new(AtomicBool::new(false));
        self.active.lock().unwrap_or_else(PoisonError::into_inner).insert(id, Arc::clone(&cancel));
        // 작업 스레드는 `jobs` 가 살아 있는 동안 끝나지 않으므로 실패하지 않는다.
        let _ = self.jobs.send(Job { id, command, timeout, cancel });
    }

    /// 취소를 요청한다. 최종 결과는 그 요청의 [`Event`] 로만 판단한다.
    pub fn cancel(&self, id: RequestId) -> bool {
        match self.active.lock().unwrap_or_else(PoisonError::into_inner).get(&id) {
            Some(flag) => {
                flag.store(true, Ordering::SeqCst);
                true
            }
            None => false,
        }
    }

    pub fn cancel_all(&self) {
        for flag in self.active.lock().unwrap_or_else(PoisonError::into_inner).values() {
            flag.store(true, Ordering::SeqCst);
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel_all();
    }
}

fn run(
    source: &mut impl DataSource,
    command: &Command,
    ctx: &OpContext,
) -> Result<Output, DbError> {
    ctx.check()?;
    match command {
        Command::Tables => source.tables(ctx).map(Output::Tables),
        Command::CanWrite => source.can_write(ctx).map(Output::CanWrite),
        Command::Browse(request) => source.browse(request, ctx).map(Output::Page),
        Command::Sql { text, limits } => {
            limits.validate()?;
            if text.trim().is_empty() {
                return Err(DbError::InvalidRequest("실행할 SQL 이 비어 있습니다".into()));
            }
            source.run_read_only(text, *limits, ctx).map(Output::Sql)
        }
    }
}
