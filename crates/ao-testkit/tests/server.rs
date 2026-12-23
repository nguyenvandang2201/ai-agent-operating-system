#![allow(clippy::unwrap_used)]

use std::time::Duration;

use ao_testkit::llm::Faults;
use ao_testkit::server::{Config, MockServer};
use serde_json::json;

async fn post(s: &MockServer) -> reqwest::Response {
    let body = json!({ "model": "m", "max_tokens": 10, "stream": true, "messages": [{ "role": "user", "content": "hi" }] });
    reqwest::Client::new()
        .post(format!("{}/v1/messages", s.url()))
        .json(&body)
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn streams_an_answer_and_bills_it() {
    let s = MockServer::local(Config {
        latency: (Duration::from_millis(50), Duration::from_millis(60)),
        ..Config::default()
    })
    .await
    .unwrap();
    let t = std::time::Instant::now();
    let text = post(&s).await.text().await.unwrap();
    assert!(t.elapsed() >= Duration::from_millis(50));
    assert!(
        text.contains("message_start") && text.contains("\"text\":\"ok\"") && text.contains("message_stop")
    );
    assert_eq!(s.bills().len(), 1);
    assert_eq!(s.stats().total, s.bills()[0].cost);
    assert_eq!(s.stats().in_flight, 0);
}

#[tokio::test]
async fn limits_the_rate_and_says_when_to_come_back() {
    let s = MockServer::local(Config {
        rpm: Some(3),
        ..Config::default()
    })
    .await
    .unwrap();
    for left in [2, 1, 0] {
        let r = post(&s).await;
        assert_eq!(r.status(), 200);
        assert_eq!(
            r.headers()["anthropic-ratelimit-requests-remaining"],
            left.to_string().as_str()
        );
    }
    let r = post(&s).await;
    assert_eq!(r.status(), 429);
    let wait: u64 = r.headers()["retry-after"].to_str().unwrap().parse().unwrap();
    assert!((1..=20).contains(&wait));
}

#[tokio::test]
async fn a_cut_answer_breaks_off_but_is_billed() {
    let s = MockServer::local(Config {
        faults: Faults {
            cut: 1.0,
            ..Faults::default()
        },
        ..Config::default()
    })
    .await
    .unwrap();
    assert!(post(&s).await.text().await.is_err());
    assert_eq!(s.bills().len(), 1);
}
