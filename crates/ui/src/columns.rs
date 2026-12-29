use crate::history::{read_private, write_private};
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

/// 숨긴 컬럼. 연결 이름, 테이블 경로, 컬럼 이름들.
type Item = (String, String, Vec<String>);

pub struct HiddenColumns {
    path: Option<PathBuf>,
    items: Mutex<Vec<Item>>,
}

impl HiddenColumns {
    pub fn open(path: Option<PathBuf>) -> Self {
        let items = Mutex::new(read_private(path.as_deref()));
        Self { path, items }
    }

    pub fn of(&self, source: &str, table: &str) -> Vec<String> {
        let items = self.items.lock().unwrap_or_else(PoisonError::into_inner);
        items
            .iter()
            .find(|i| i.0 == source && i.1 == table)
            .map(|i| i.2.clone())
            .unwrap_or_default()
    }

    pub fn set(&self, source: String, table: String, hidden: Vec<String>) -> bool {
        let mut items = self.items.lock().unwrap_or_else(PoisonError::into_inner);
        items.retain(|i| i.0 != source || i.1 != table);
        if !hidden.is_empty() {
            items.push((source, table, hidden));
        }
        write_private(self.path.as_deref(), &*items)
    }
}
