//! `mock-llm`: the mock model as a server.

use std::net::SocketAddr;
use std::time::Duration;

use ao_testkit::llm::Faults;
use ao_testkit::server::{Config, MockServer};
use clap::Parser;

#[derive(Parser)]
struct Args {
    #[arg(long, default_value = "127.0.0.1:26300")]
    listen: SocketAddr,
    /// Shortest and longest answer time in milliseconds.
    #[arg(long, default_value_t = 200)]
    min_ms: u64,
    #[arg(long, default_value_t = 800)]
    max_ms: u64,
    /// Requests per minute; no limit when absent.
    #[arg(long)]
    rpm: Option<u32>,
    #[arg(long, default_value_t = 0.0)]
    rate_limited: f64,
    #[arg(long, default_value_t = 0.0)]
    overloaded: f64,
    #[arg(long, default_value_t = 0.0)]
    cut: f64,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let a = Args::parse();
    let config = Config {
        latency: (
            Duration::from_millis(a.min_ms),
            Duration::from_millis(a.max_ms.max(a.min_ms)),
        ),
        faults: Faults {
            rate_limited: a.rate_limited,
            overloaded: a.overloaded,
            cut: a.cut,
        },
        rpm: a.rpm,
        ..Config::default()
    };
    let server = MockServer::start(a.listen, config).await?;
    println!("mock model on {}", server.url());
    server.wait().await;
    Ok(())
}
