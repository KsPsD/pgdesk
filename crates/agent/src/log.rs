use pgdesk_postgres::Connection;
use serde_json::json;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_BYTES: u64 = 1024 * 1024;

/// 에이전트가 무엇을 물었는지 남긴다. 결과는 남기지 않는다. 화면의 "에이전트 기록" 이 읽는다.
pub struct Log(Option<PathBuf>);

impl Log {
    pub fn none() -> Self {
        Self(None)
    }

    pub fn open() -> Self {
        Self(Connection::folder().map(|folder| folder.join("agent-log.jsonl")))
    }

    /// 실행하기 전에 적어 취소하거나 실패한 것도 남는다. 못 적어도 조회는 막지 않는다.
    pub fn add(&self, source: &str, tool: &str, detail: &str) {
        let Some(path) = &self.0 else { return };
        let at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs());
        let line = json!({ "at": at, "source": source, "tool": tool, "detail": detail });
        if fs::metadata(path).is_ok_and(|m| m.len() > MAX_BYTES) {
            let _ = fs::rename(path, path.with_extension("old.jsonl"));
        }
        let file = OpenOptions::new().append(true).create(true).mode(0o600).open(path);
        // 한 번에 써야 여러 프로세스의 줄이 섞이지 않는다.
        let _ = file.and_then(|mut f| f.write_all(format!("{line}\n").as_bytes()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn questions_are_appended_privately_and_old_ones_move_aside() {
        let folder = std::env::temp_dir().join(format!("pgdesk-log-{}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        let path = folder.join("agent-log.jsonl");
        let log = Log(Some(path.clone()));
        log.add("a", "sql", "select 1\nfrom t");
        log.add("a", "sql", "select 2");
        assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 2);
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        log.add("a", "sql", &"x".repeat(MAX_BYTES as usize));
        log.add("a", "sql", "select 3");
        let now = fs::read_to_string(&path).unwrap();
        fs::remove_dir_all(folder).unwrap();
        assert!(now.lines().count() == 1 && now.contains("select 3"));
    }
}
