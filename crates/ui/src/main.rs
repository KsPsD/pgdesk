use clap::Parser;
use pgdesk_core::fake::FakeSource;
use std::net::Ipv4Addr;
use tokio::net::TcpListener;

/// 로컬 브라우저 화면. 이 컴퓨터(127.0.0.1)에서만 열린다.
#[derive(Parser)]
#[command(name = "pgdesk-ui", version)]
struct Cli {
    #[arg(long, default_value_t = 4777)]
    port: u16,
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, Cli::parse().port)).await?;
    let port = listener.local_addr()?.port();
    let token = pgdesk_ui::new_token()?;
    println!("http://127.0.0.1:{port}/?token={token}");
    axum::serve(listener, pgdesk_ui::app(FakeSource::default, port, token)).await
}
