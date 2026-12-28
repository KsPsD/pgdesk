use clap::Parser;
use std::io::Read;
use std::net::Ipv4Addr;
use std::process::ExitCode;
use tokio::net::TcpListener;

/// 로컬 브라우저 화면. 이 컴퓨터(127.0.0.1)에서만 열린다.
#[derive(Parser)]
#[command(name = "pgdesk-ui", version)]
struct Cli {
    /// ~/.config/pgdesk/connections.json 에 있는 연결 이름. 없으면 모의 데이터
    #[arg(long)]
    connection: Option<String>,
    #[arg(long, default_value_t = 4777)]
    port: u16,
    /// 표준 입력이 닫히면 끝낸다. 맥 앱이 서버를 남기지 않으려고 쓴다.
    #[arg(long)]
    exit_with_stdin: bool,
}

#[tokio::main]
async fn main() -> ExitCode {
    match serve(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn serve(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    let (name, open) = pgdesk_postgres::open(cli.connection.as_deref())?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, cli.port))
        .await
        .map_err(|e| format!("{} 포트를 열지 못했습니다: {e}", cli.port))?;
    if cli.exit_with_stdin {
        std::thread::spawn(|| {
            let mut buffer = [0; 64];
            while std::io::stdin().read(&mut buffer).is_ok_and(|n| n > 0) {}
            std::process::exit(0);
        });
    }
    let port = listener.local_addr()?.port();
    let token = pgdesk_ui::new_token()?;
    println!("http://127.0.0.1:{port}/?token={token}");
    axum::serve(listener, pgdesk_ui::app(open, name, port, token)).await?;
    Ok(())
}
