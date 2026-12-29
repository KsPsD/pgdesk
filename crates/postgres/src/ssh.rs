use crate::Connection;
use pgdesk_core::DbError;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{Join, join};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

/// `ssh -W` 의 표준 입출력을 그대로 연결로 쓴다. 이 컴퓨터에 포트를 열지 않는다.
/// 인증과 호스트 확인은 사용자의 ssh 설정을 따르고, 물어봐야 하면 실패한다.
pub(crate) struct Ssh(Child);

pub(crate) type Stream = Join<ChildStdout, ChildStdin>;

pub(crate) const FAILED: DbError =
    DbError::Connect("SSH 로 서버에 닿지 못했습니다. SSH 접속과 그쪽의 DB 포트를 확인하세요");

pub(crate) fn open(destination: &str, to: &Connection) -> Result<(Ssh, Stream), DbError> {
    let target = if to.host.contains(':') {
        format!("[{}]:{}", to.host, to.port)
    } else {
        format!("{}:{}", to.host, to.port)
    };
    let mut child = Command::new("ssh")
        .args(["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10"])
        .args(["-o", "ServerAliveInterval=15", "-W", &target, "--", destination])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| FAILED)?;
    let (Some(output), Some(input)) = (child.stdout.take(), child.stdin.take()) else {
        return Err(FAILED);
    };
    Ok((Ssh(child), join(output, input)))
}

impl Ssh {
    /// 보낸 것이 모두 전달되고 서버가 연결을 닫을 때까지 기다린다.
    pub(crate) async fn finished(&mut self) {
        let _ = self.0.wait().await;
    }

    /// 접속에 실패했을 때, SSH 가 원인이면 그 오류를 준다.
    pub(crate) async fn failure(&mut self) -> Option<DbError> {
        let status = timeout(Duration::from_millis(500), self.0.wait()).await.ok()?.ok()?;
        (!status.success()).then_some(FAILED)
    }
}
