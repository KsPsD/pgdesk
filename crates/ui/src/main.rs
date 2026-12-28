use clap::Parser;
use std::net::Ipv4Addr;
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
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let cli = Cli::parse();
    let (name, open) =
        pgdesk_postgres::open(cli.connection.as_deref()).map_err(std::io::Error::other)?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, cli.port)).await?;
    let port = listener.local_addr()?.port();
    let token = pgdesk_ui::new_token()?;
    println!("http://127.0.0.1:{port}/?token={token}");
    axum::serve(listener, pgdesk_ui::app(open, name, port, token)).await
}
