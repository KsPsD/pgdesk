use clap::Parser;
use std::process::ExitCode;

/// 로컬 브라우저 화면. 이 컴퓨터(127.0.0.1)에서만 열린다.
#[derive(Parser)]
#[command(name = "pgdesk-ui", version)]
struct Cli {
    /// ~/.config/pgdesk/connections.json 에 있는 연결 이름. 없으면 모의 데이터
    #[arg(long)]
    connection: Option<String>,
    #[arg(long, default_value_t = 4777)]
    port: u16,
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let served = async {
        let server = pgdesk_ui::bind(cli.connection.as_deref(), cli.port, |_| ()).await?;
        println!("{}", server.url);
        server.run().await
    };
    match served.await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
