use std::error::Error as StdError;
use std::net::TcpListener;

use rexcode_workspace::preview::Preview;

type TestResult = Result<(), Box<dyn StdError>>;

#[test]
fn accepts_only_explicit_loopback_urls() {
    for url in [
        "http://localhost:3000",
        "https://127.0.0.1:8443/path?q=1",
        "http://[::1]:80/",
    ] {
        assert!(Preview::parse(url).is_ok(), "rejected {url}");
    }
    for url in [
        "http://localhost",
        "http://localhost:0",
        "http://localhost:+80",
        "http://example.com:80",
        "http://10.0.0.1:80",
        "http://0.0.0.0:80",
        "http://localhost:80@example.com:80",
        "http://user@localhost:80",
        "http://example.com\\@localhost:80",
        "file:///etc/passwd",
        "--help",
    ] {
        assert!(Preview::parse(url).is_err(), "accepted {url}");
    }
}

#[test]
fn reports_status_and_opener_failures() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}", listener.local_addr()?);
    let preview = Preview::parse(&url)?;
    assert!(preview.is_listening());
    preview.open_with("true")?;
    assert!(preview.open_with("false").is_err());
    drop(listener);
    assert!(!preview.is_listening());
    Ok(())
}
