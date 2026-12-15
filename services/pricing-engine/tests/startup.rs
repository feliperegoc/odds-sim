//! The engine must not stay up, healthy and idle when its pricing thread dies (it did after
//! starting before the broker: Docker reported it healthy and it priced nothing). Exiting
//! with an error lets the container's restart policy try again.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn exits_with_an_error_when_the_broker_is_unreachable() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pricing-engine"))
        .env("ENGINE_BROKERS", "127.0.0.1:1")
        .env("ENGINE_HTTP_ADDR", "127.0.0.1:0")
        .env("ENGINE_OTLP_ENDPOINT", "")
        .env("ENGINE_VALKEY_URL", "redis://127.0.0.1:1")
        .env("ENGINE_CLICKHOUSE_URL", "http://127.0.0.1:1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("engine binary");
    let deadline = Instant::now() + Duration::from_secs(40);
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait") {
            break Some(status);
        }
        if Instant::now() > deadline {
            child.kill().ok();
            break None;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let status = status.expect("the engine kept running without a broker");
    assert!(!status.success());
}
