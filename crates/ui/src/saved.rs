use crate::history::{read_private, write_private};
use pgdesk_core::DbError;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

const MAX_NAME: usize = 80;

/// 연결, 이름, SQL.
type Item = (String, String, String);

/// 이름을 붙여 둔 SQL. 연결마다 따로 두고 이름 순서로 보여 준다.
pub struct Saved {
    path: Option<PathBuf>,
    items: Mutex<Vec<Item>>,
}

impl Saved {
    /// `path` 가 없으면 메모리에만 둔다.
    pub fn open(path: Option<PathBuf>) -> Self {
        let items = read_private(path.as_deref());
        Self { path, items: Mutex::new(items) }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Item>> {
        self.items.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 이름과 SQL.
    pub fn of(&self, source: &str) -> Vec<(String, String)> {
        self.lock()
            .iter()
            .filter(|i| i.0 == source)
            .map(|(_, name, sql)| (name.clone(), sql.clone()))
            .collect()
    }

    /// 같은 이름이 있으면 바꾼다.
    pub fn save(&self, source: &str, name: &str, sql: &str) -> Result<(), DbError> {
        let (name, sql) = (name.trim(), sql.trim());
        let invalid = |m: String| Err(DbError::InvalidRequest(m));
        if name.is_empty() || sql.is_empty() {
            return invalid("이름과 SQL 을 모두 입력하세요".into());
        }
        if name.chars().count() > MAX_NAME {
            return invalid(format!("이름은 {MAX_NAME}자까지 쓸 수 있습니다"));
        }
        let mut items = self.lock();
        items.retain(|i| (i.0.as_str(), i.1.as_str()) != (source, name));
        items.push((source.into(), name.into(), sql.into()));
        items.sort();
        self.keep(&items)
    }

    pub fn delete(&self, source: &str, name: &str) -> Result<(), DbError> {
        let mut items = self.lock();
        items.retain(|i| (i.0.as_str(), i.1.as_str()) != (source, name));
        self.keep(&items)
    }

    fn keep(&self, items: &[Item]) -> Result<(), DbError> {
        if write_private(self.path.as_deref(), &items) {
            Ok(())
        } else {
            Err(DbError::InvalidRequest(
                "파일에 저장하지 못했습니다. 앱을 끄면 바꾼 내용이 사라집니다".into(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn failing_to_write_is_reported() {
        let saved = Saved::open(Some("/nonexistent/pgdesk/saved.json".into()));
        assert!(saved.save("a", "n", "select 1").is_err());
        assert_eq!(saved.of("a").len(), 1);
    }
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn saved_queries_survive_a_restart_and_belong_to_a_source() {
        let path = std::env::temp_dir().join(format!("pgdesk-saved-{}.json", std::process::id()));
        let saved = Saved::open(Some(path.clone()));
        saved.save("a", "둘", "select 2").unwrap();
        saved.save("a", " 하나 ", "select 0").unwrap();
        saved.save("a", "하나", " select 1 ").unwrap();
        saved.save("b", "하나", "select 3").unwrap();
        for (name, sql) in [(" ", "select 1"), ("x", " "), ("가".repeat(81).as_str(), "select 1")]
        {
            assert!(saved.save("a", name, sql).is_err());
        }
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);

        let again = Saved::open(Some(path.clone()));
        let pair = |name: &str, sql: &str| (name.to_owned(), sql.to_owned());
        assert_eq!(again.of("a"), [pair("둘", "select 2"), pair("하나", "select 1")]);
        again.delete("a", "하나").unwrap();
        let last = Saved::open(Some(path.clone()));
        fs::remove_file(path).unwrap();
        assert_eq!(last.of("a"), [pair("둘", "select 2")]);
        assert_eq!(last.of("b"), [pair("하나", "select 3")]);
    }
}
