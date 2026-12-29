use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

const KEEP: usize = 200;

/// 못 읽으면 처음부터 시작한다.
pub fn read_private<T: DeserializeOwned + Default>(path: Option<&Path>) -> T {
    path.and_then(|p| fs::read(p).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// 고객 정보가 있을 수 있어 본인만 읽게 한다. 파일에 남기지 못했으면 `false`.
pub fn write_private(path: Option<&Path>, value: &impl Serialize) -> bool {
    let Some(path) = path else { return true };
    let Ok(bytes) = serde_json::to_vec(value) else { return false };
    let next = path.with_extension("tmp");
    let written = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&next)
        .and_then(|mut file| file.write_all(&bytes));
    written.and_then(|()| fs::rename(&next, path)).is_ok()
}

/// 실행한 SQL. 연결 이름과 함께 최근 것부터 둔다. 결과는 남기지 않는다.
pub struct History {
    path: Option<PathBuf>,
    items: Mutex<Vec<(String, String)>>,
}

impl History {
    /// `path` 가 없으면 메모리에만 둔다.
    pub fn open(path: Option<PathBuf>) -> Self {
        let items = read_private(path.as_deref());
        Self { path, items: Mutex::new(items) }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<(String, String)>> {
        self.items.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn of(&self, source: &str) -> Vec<String> {
        self.lock().iter().filter(|i| i.0 == source).map(|i| i.1.clone()).collect()
    }

    pub fn add(&self, source: &str, sql: &str) {
        let item = (source.to_owned(), sql.trim().to_owned());
        let mut items = self.lock();
        items.retain(|i| *i != item);
        items.insert(0, item);
        items.truncate(KEEP);
        self.save(&items);
    }

    pub fn clear(&self, source: &str) {
        let mut items = self.lock();
        items.retain(|i| i.0 != source);
        self.save(&items);
    }

    fn save(&self, items: &[(String, String)]) {
        // 못 남겨도 조회는 막지 않는다.
        let _ = write_private(self.path.as_deref(), &items);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn history_survives_a_restart_and_is_private() {
        let path = std::env::temp_dir().join(format!("pgdesk-history-{}.json", std::process::id()));
        let history = History::open(Some(path.clone()));
        for sql in ["select 1", "select 2", " select 1 "] {
            history.add("a", sql);
        }
        history.add("b", "select 3");
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let again = History::open(Some(path.clone()));
        assert_eq!(again.of("a"), ["select 1", "select 2"]);
        again.clear("a");
        let last = History::open(Some(path.clone()));
        fs::remove_file(path).unwrap();
        assert!(last.of("a").is_empty());
        assert_eq!(last.of("b"), ["select 3"]);
    }
}
