//! The API must not stay up and unready forever when its feed thread dies (it did after
//! starting before the broker: it answered 503 until restarted by hand). Exiting
//! with an error lets the container's restart policy try again.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn exits_with_an_error_when_the_broker_is_unreachable() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_distribution-api"))
        .env("API_BROKERS", "127.0.0.1:1")
        .env("API_HTTP_ADDR", "127.0.0.1:0")
        .env("API_OTLP_ENDPOINT", "")
        .env("API_VALKEY_URL", "redis://127.0.0.1:1")
        .env("API_POSTGRES_URL", "postgres://odds@127.0.0.1:1/odds")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("api binary");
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
    let status = status.expect("the API kept running without a broker");
    assert!(!status.success());
}
