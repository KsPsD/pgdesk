use serde::Deserialize;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

const SHOWN: usize = 300;
/// CLI 와 MCP 가 남긴 기록. 커지면 앞의 것이 뒤의 이름으로 옮겨진다.
const FILES: [&str; 2] = ["agent-log.jsonl", "agent-log.old.jsonl"];

/// 기록 한 줄.
#[derive(Deserialize)]
pub struct Question {
    /// 1970년부터의 초. 화면에서 이 컴퓨터의 시각으로 바꾼다.
    pub at: u64,
    pub source: String,
    pub tool: String,
    pub detail: String,
}

/// 최근 것부터. 깨진 줄은 건너뛴다.
pub fn recent(folder: Option<&Path>) -> Vec<Question> {
    let Some(folder) = folder else { return Vec::new() };
    let mut found = Vec::new();
    for name in FILES {
        let text = fs::read_to_string(folder.join(name)).unwrap_or_default();
        found.extend(text.lines().rev().filter_map(|l| serde_json::from_str(l).ok()));
    }
    found.truncate(SHOWN);
    found
}

pub fn clear(folder: Option<&Path>) -> bool {
    let Some(folder) = folder else { return true };
    let gone = |name| match fs::remove_file(folder.join(name)) {
        Ok(()) => true,
        Err(error) => error.kind() == ErrorKind::NotFound,
    };
    FILES.map(gone) == [true; 2]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_files_are_read_newest_first_and_cleared_together() {
        let folder = std::env::temp_dir().join(format!("pgdesk-asked-{}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        let line = |n: u64| format!(r#"{{"at":{n},"source":"a","tool":"sql","detail":"x"}}"#);
        fs::write(folder.join(FILES[1]), format!("{}\n{}\n", line(1), line(2))).unwrap();
        fs::write(folder.join(FILES[0]), format!("{}\n{{깨진\n{}\n", line(3), line(4))).unwrap();
        let at: Vec<_> = recent(Some(&folder)).iter().map(|q| q.at).collect();
        assert_eq!(at, [4, 3, 2, 1]);
        assert!(clear(Some(&folder)) && recent(Some(&folder)).is_empty() && clear(Some(&folder)));
        fs::remove_dir(folder).unwrap();
    }
}
