//! The mock model over HTTP, speaking the streaming Messages API.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ao_core::{Price, Usage, Usd};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures::StreamExt as _;
use rand::RngExt as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::llm::{self, Fault, Faults};

/// The header a caller names its call in, so that bills can be compared with a ledger.
pub const CALL_HEADER: &str = "x-ao-call";

#[derive(Debug, Clone)]
pub struct Config {
    /// Each answer takes a time drawn evenly from this range.
    pub latency: (Duration, Duration),
    pub faults: Faults,
    /// Requests per minute before 429, as a refilling bucket; `None` for no limit.
    pub rpm: Option<u32>,
    pub price: Price,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            latency: (Duration::ZERO, Duration::ZERO),
            faults: Faults::default(),
            rpm: None,
            price: Price::CLAUDE_OPUS_5_6,
        }
    }
}

/// One answer the mock would have charged for.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bill {
    pub call: String,
    pub usage: Usage,
    pub cost: Usd,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Stats {
    pub requests: u64,
    /// Answers by HTTP status, and `cut` for connections dropped on purpose.
    pub answers: BTreeMap<String, u64>,
    pub total: Usd,
    pub in_flight: u64,
    pub max_in_flight: u64,
    /// Requests that arrived while the bucket was empty.
    pub over_limit: u64,
}

#[derive(Default)]
struct Books {
    stats: Stats,
    bills: Vec<Bill>,
    bucket: Option<(f64, Instant)>,
}

#[derive(Clone)]
struct App {
    config: Arc<Config>,
    books: Arc<Mutex<Books>>,
}

impl App {
    fn books(&self) -> std::sync::MutexGuard<'_, Books> {
        self.books.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn count(&self, answer: &str) {
        let mut b = self.books();
        *b.stats.answers.entry(answer.to_owned()).or_default() += 1;
    }

    /// Takes a request from the bucket; `Err` is the wait until the next one, `Ok` what is left.
    fn admit(&self) -> Result<Option<f64>, f64> {
        let Some(rpm) = self.config.rpm else {
            return Ok(None);
        };
        let (cap, rate) = (f64::from(rpm), f64::from(rpm) / 60.0);
        let mut b = self.books();
        let now = Instant::now();
        let (level, at) = b.bucket.unwrap_or((cap, now));
        let level = (level + now.duration_since(at).as_secs_f64() * rate).min(cap);
        if level < 1.0 {
            b.bucket = Some((level, now));
            b.stats.over_limit += 1;
            return Err((1.0 - level) / rate);
        }
        b.bucket = Some((level - 1.0, now));
        Ok(Some(level - 1.0))
    }
}

/// Lowers the in-flight count however the request ends.
struct InFlight(App);
impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.books().stats.in_flight -= 1;
    }
}

fn error(status: u16, kind: &str, message: &str, retry_after: Option<f64>) -> Response {
    let body = json!({ "type": "error", "error": { "type": kind, "message": message } });
    let mut r = (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        axum::Json(body),
    )
        .into_response();
    if let Some(v) = retry_after.and_then(|s| HeaderValue::from_str(&format!("{}", s.ceil().max(1.0))).ok()) {
        r.headers_mut().insert("retry-after", v);
    }
    r
}

fn sse(event: &Value) -> Bytes {
    format!(
        "event: {}\ndata: {event}\n\n",
        event["type"].as_str().unwrap_or("message")
    )
    .into()
}

fn stream_events(id: &str, model: &Value, r: &llm::Reply) -> Vec<Bytes> {
    let mut out = vec![sse(&json!({ "type": "message_start", "message": {
        "id": id, "type": "message", "role": "assistant", "model": model, "content": [],
        "stop_reason": null, "stop_sequence": null,
        "usage": { "input_tokens": r.usage.input, "output_tokens": 1,
            "cache_read_input_tokens": r.usage.cache_read, "cache_creation_input_tokens": r.usage.cache_write }
    } }))];
    for (index, b) in r.content.iter().enumerate() {
        let (start, delta) = match b["type"].as_str() {
            Some("text") => (
                json!({ "type": "text", "text": "" }),
                json!({ "type": "text_delta", "text": b["text"] }),
            ),
            Some("tool_use") => (
                json!({ "type": "tool_use", "id": b["id"], "name": b["name"], "input": {} }),
                json!({ "type": "input_json_delta", "partial_json": b["input"].to_string() }),
            ),
            _ => (
                json!({ "type": "thinking", "thinking": "", "signature": "" }),
                json!({ "type": "signature_delta", "signature": b["signature"] }),
            ),
        };
        out.push(sse(
            &json!({ "type": "content_block_start", "index": index, "content_block": start }),
        ));
        out.push(sse(
            &json!({ "type": "content_block_delta", "index": index, "delta": delta }),
        ));
        out.push(sse(&json!({ "type": "content_block_stop", "index": index })));
    }
    out.push(sse(&json!({ "type": "message_delta",
        "delta": { "stop_reason": r.stop, "stop_sequence": null },
        "usage": { "output_tokens": r.usage.output } })));
    out.push(sse(&json!({ "type": "message_stop" })));
    out
}

async fn messages(State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    {
        let mut b = app.books();
        b.stats.requests += 1;
        b.stats.in_flight += 1;
        b.stats.max_in_flight = b.stats.max_in_flight.max(b.stats.in_flight);
    }
    let in_flight = InFlight(app.clone());
    let left = match app.admit() {
        Ok(left) => left,
        Err(wait) => {
            app.count("429");
            return error(429, "rate_limit_error", "rate limited", Some(wait));
        }
    };
    let fault = app.config.faults.draw();
    match fault {
        Some(Fault::RateLimited) => {
            app.count("429");
            return error(429, "rate_limit_error", "rate limited (injected)", Some(1.0));
        }
        Some(Fault::Overloaded) => {
            app.count("529");
            return error(529, "overloaded_error", "overloaded (injected)", None);
        }
        _ => {}
    }
    let Ok(req) = serde_json::from_slice::<Value>(&body) else {
        app.count("400");
        return error(400, "invalid_request_error", "the body is not JSON", None);
    };
    let reply = match llm::reply(&req) {
        Ok(r) => r,
        Err(e) => {
            app.count("400");
            return error(400, "invalid_request_error", &e.0, None);
        }
    };
    let (lo, hi) = app.config.latency;
    if hi > Duration::ZERO {
        let ms = rand::rng().random_range(lo.as_millis() as u64..=hi.as_millis() as u64);
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
    // From here on the tokens are generated: they are billed even if nobody reads them.
    let id = format!("msg_{:016x}", rand::random::<u64>());
    {
        let call = headers
            .get(CALL_HEADER)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let cost = app.config.price.cost(&reply.usage);
        let mut b = app.books();
        b.stats.total += cost;
        b.bills.push(Bill {
            call,
            usage: reply.usage,
            cost,
        });
    }
    let mut events = stream_events(&id, &req["model"], &reply);
    if fault == Some(Fault::Cut) {
        app.count("cut");
        events.truncate(events.len() / 2);
    } else {
        app.count("200");
    }
    let cut = fault == Some(Fault::Cut);
    // The pause lets the first events reach the caller before the connection breaks.
    let tail = futures::stream::iter(cut.then_some(())).then(|()| async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        Err(std::io::Error::other("cut"))
    });
    let stream = futures::stream::iter(events.into_iter().map(Ok::<_, std::io::Error>))
        .chain(tail)
        .map(move |x| {
            let _held = &in_flight;
            x
        });
    let mut r = Response::new(Body::from_stream(stream));
    let h = r.headers_mut();
    h.insert("content-type", HeaderValue::from_static("text/event-stream"));
    if let (Some(left), Some(rpm)) = (left, app.config.rpm) {
        h.insert("anthropic-ratelimit-requests-limit", HeaderValue::from(rpm));
        h.insert(
            "anthropic-ratelimit-requests-remaining",
            HeaderValue::from(left as u64),
        );
    }
    r
}

/// A running mock.
pub struct MockServer {
    pub addr: SocketAddr,
    app: App,
    task: tokio::task::JoinHandle<()>,
}

impl MockServer {
    /// Starts on `addr`; port 0 picks a free one.
    pub async fn start(addr: SocketAddr, config: Config) -> std::io::Result<Self> {
        let app = App {
            config: Arc::new(config),
            books: Arc::default(),
        };
        let router = Router::new()
            .route("/v1/messages", post(messages))
            .route(
                "/mock/stats",
                get(|State(a): State<App>| async move { axum::Json(a.books().stats.clone()) }),
            )
            .route(
                "/mock/bills",
                get(|State(a): State<App>| async move { axum::Json(a.books().bills.clone()) }),
            )
            .layer(axum::extract::DefaultBodyLimit::max(64 << 20))
            .with_state(app.clone());
        let listener = tokio::net::TcpListener::bind(addr).await?;
        let addr = listener.local_addr()?;
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(Self { addr, app, task })
    }

    /// Starts on a free port of the project's range (26000-26999).
    pub async fn local(config: Config) -> std::io::Result<Self> {
        let first = rand::rng().random_range(26_300..26_390);
        let mut last = std::io::Error::other("no port tried");
        for port in (first..26_400).chain(26_300..first) {
            match Self::start(SocketAddr::from(([127, 0, 0, 1], port)), config.clone()).await {
                Ok(s) => return Ok(s),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    #[must_use]
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    #[must_use]
    pub fn stats(&self) -> Stats {
        self.app.books().stats.clone()
    }

    #[must_use]
    pub fn bills(&self) -> Vec<Bill> {
        self.app.books().bills.clone()
    }

    /// Runs until the process ends.
    pub async fn wait(self) {
        let mut this = self;
        let _ = (&mut this.task).await;
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}
