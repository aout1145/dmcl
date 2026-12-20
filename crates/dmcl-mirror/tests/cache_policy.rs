use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dmcl_mirror::{FetchOptions, MirrorPolicy, MirrorSet, RequestOptions, Source};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct TestServer {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<String>>>,
    count: Arc<AtomicUsize>,
}

impl TestServer {
    fn source() -> Source {
        Source::new(
            FetchOptions::default(),
            MirrorSet::new(Vec::new()),
            MirrorPolicy::OfficialFirst,
        )
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    fn requests(&self) -> Vec<String> {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn count(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }
}

async fn read_request_head(socket: &mut TcpStream) -> String {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        match socket.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
        }
    }
    String::from_utf8_lossy(&buffer).into_owned()
}

fn response(status: &str, headers: &[(&str, &str)], body: &str) -> String {
    let mut out = format!("HTTP/1.1 {status}\r\n");
    for (name, value) in headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ));
    out
}

async fn spawn_server(
    responder: impl Fn(usize, &str) -> String + Send + Sync + 'static,
    delay: Duration,
) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let count = Arc::new(AtomicUsize::new(0));
    let responder = Arc::new(responder);
    let task_requests = Arc::clone(&requests);
    let task_count = Arc::clone(&count);
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let n = task_count.fetch_add(1, Ordering::SeqCst) + 1;
            let responder = Arc::clone(&responder);
            let requests = Arc::clone(&task_requests);
            tokio::spawn(async move {
                let request = read_request_head(&mut socket).await;
                requests
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(request.clone());
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                let _ = socket.write_all(responder(n, &request).as_bytes()).await;
            });
        }
    });
    TestServer {
        addr,
        requests,
        count,
    }
}

#[tokio::test]
async fn no_store_always_goes_to_network() {
    let server = spawn_server(
        |n, _| {
            response(
                "200 OK",
                &[
                    ("Content-Type", "application/json"),
                    ("Cache-Control", "no-store"),
                ],
                &format!(r#"{{"n":{n}}}"#),
            )
        },
        Duration::ZERO,
    )
    .await;
    let source = TestServer::source();
    let url = server.url("/no-store");

    let first: Value = source.fetch_json(&url).await.unwrap();
    let second: Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(first["n"], 1);
    assert_eq!(second["n"], 2);
    assert_eq!(server.count(), 2);
}

#[tokio::test]
async fn max_age_caches_while_no_cache_and_zero_age_refetch() {
    let cached = spawn_server(
        |n, _| {
            response(
                "200 OK",
                &[("Cache-Control", "max-age=60")],
                &format!(r#"{{"n":{n}}}"#),
            )
        },
        Duration::ZERO,
    )
    .await;
    let source = TestServer::source();
    let url = cached.url("/max-age");
    let first: Value = source.fetch_json(&url).await.unwrap();
    let second: Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(first["n"], 1);
    assert_eq!(second["n"], 1);
    assert_eq!(cached.count(), 1);

    for directive in ["no-cache", "max-age=0"] {
        let fresh = spawn_server(
            move |n, _| {
                response(
                    "200 OK",
                    &[("Cache-Control", directive)],
                    &format!(r#"{{"n":{n}}}"#),
                )
            },
            Duration::ZERO,
        )
        .await;
        let url = fresh.url("/fresh");
        let first: Value = source.fetch_json(&url).await.unwrap();
        let second: Value = source.fetch_json(&url).await.unwrap();
        assert_eq!(first["n"], 1);
        assert_eq!(second["n"], 2);
        assert_eq!(fresh.count(), 2);
    }
}

#[tokio::test]
async fn etag_revalidation_sends_validator_and_merges_304_headers() {
    let server = spawn_server(
        |n, _| match n {
            1 => response(
                "200 OK",
                &[
                    ("Content-Type", "application/json"),
                    ("Cache-Control", "max-age=0"),
                    ("ETag", "\"v1\""),
                    ("X-Stage", "first"),
                    ("X-Keep", "yes"),
                ],
                r#"{"v":"old"}"#,
            ),
            _ => response(
                "304 Not Modified",
                &[
                    ("Cache-Control", "max-age=60"),
                    ("ETag", "\"v1\""),
                    ("X-Stage", "refreshed"),
                ],
                "",
            ),
        },
        Duration::ZERO,
    )
    .await;
    let source = TestServer::source();
    let url = server.url("/etag");

    let first: Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(first["v"], "old");
    let second = source
        .fetch(&url, &RequestOptions::default())
        .await
        .unwrap();
    assert_eq!(second.status.as_u16(), 200);
    assert_eq!(second.text, r#"{"v":"old"}"#);
    assert_eq!(second.headers.get("x-stage").unwrap(), "refreshed");
    assert_eq!(second.headers.get("x-keep").unwrap(), "yes");
    assert_eq!(server.count(), 2);
    let requests = server.requests();
    assert!(
        requests[1]
            .to_ascii_lowercase()
            .contains("if-none-match: \"v1\"")
    );

    // 304 带回 max-age=60 后，后续请求直接命中缓存。
    let third: Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(third["v"], "old");
    assert_eq!(server.count(), 2);
}

#[tokio::test]
async fn last_modified_revalidation_sends_condition_and_merges_304() {
    let server = spawn_server(
        |n, _| match n {
            1 => response(
                "200 OK",
                &[
                    ("Content-Type", "application/json"),
                    ("Cache-Control", "max-age=0"),
                    ("Last-Modified", "Wed, 21 Oct 2015 07:28:00 GMT"),
                    ("X-Stage", "first"),
                    ("X-Keep", "yes"),
                ],
                r#"{"v":"old"}"#,
            ),
            _ => response(
                "304 Not Modified",
                &[
                    ("Cache-Control", "max-age=60"),
                    ("Last-Modified", "Wed, 21 Oct 2015 07:28:00 GMT"),
                    ("X-Stage", "refreshed"),
                ],
                "",
            ),
        },
        Duration::ZERO,
    )
    .await;
    let source = TestServer::source();
    let url = server.url("/last-modified");

    let first: Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(first["v"], "old");
    let second = source
        .fetch(&url, &RequestOptions::default())
        .await
        .unwrap();
    assert_eq!(second.status.as_u16(), 200);
    assert_eq!(second.text, r#"{"v":"old"}"#);
    assert_eq!(second.headers.get("x-stage").unwrap(), "refreshed");
    assert_eq!(second.headers.get("x-keep").unwrap(), "yes");
    assert_eq!(server.count(), 2);
    let requests = server.requests();
    assert!(
        requests[1]
            .to_ascii_lowercase()
            .contains("if-modified-since: wed, 21 oct 2015 07:28:00 gmt")
    );

    let third: Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(third["v"], "old");
    assert_eq!(server.count(), 2);
}

#[tokio::test]
async fn expires_controls_freshness_without_local_fallback() {
    let fresh = spawn_server(
        |n, _| {
            response(
                "200 OK",
                &[
                    ("Content-Type", "application/json"),
                    ("Expires", "Fri, 01 Jan 2100 00:00:00 GMT"),
                ],
                &format!(r#"{{"n":{n}}}"#),
            )
        },
        Duration::ZERO,
    )
    .await;
    let source = TestServer::source();
    let url = fresh.url("/expires-future");
    let first: Value = source.fetch_json(&url).await.unwrap();
    let second: Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(first["n"], 1);
    assert_eq!(second["n"], 1);
    assert_eq!(fresh.count(), 1);

    let stale = spawn_server(
        |n, _| {
            response(
                "200 OK",
                &[
                    ("Content-Type", "application/json"),
                    ("Expires", "Wed, 21 Oct 2015 07:28:00 GMT"),
                ],
                &format!(r#"{{"n":{n}}}"#),
            )
        },
        Duration::ZERO,
    )
    .await;
    let url = stale.url("/expires-past");
    let first: Value = source.fetch_json(&url).await.unwrap();
    let second: Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(first["n"], 1);
    assert_eq!(second["n"], 2);
    assert_eq!(stale.count(), 2);
}

#[tokio::test]
async fn age_participates_in_freshness() {
    let fresh = spawn_server(
        |n, _| {
            response(
                "200 OK",
                &[
                    ("Content-Type", "application/json"),
                    ("Cache-Control", "max-age=60"),
                    ("Age", "5"),
                ],
                &format!(r#"{{"n":{n}}}"#),
            )
        },
        Duration::ZERO,
    )
    .await;
    let source = TestServer::source();
    let url = fresh.url("/age-fresh");
    let first: Value = source.fetch_json(&url).await.unwrap();
    let second: Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(first["n"], 1);
    assert_eq!(second["n"], 1);
    assert_eq!(fresh.count(), 1);

    let stale = spawn_server(
        |n, _| {
            response(
                "200 OK",
                &[
                    ("Content-Type", "application/json"),
                    ("Cache-Control", "max-age=10"),
                    ("Age", "20"),
                ],
                &format!(r#"{{"n":{n}}}"#),
            )
        },
        Duration::ZERO,
    )
    .await;
    let url = stale.url("/age-stale");
    let first: Value = source.fetch_json(&url).await.unwrap();
    let second: Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(first["n"], 1);
    assert_eq!(second["n"], 2);
    assert_eq!(stale.count(), 2);
}

#[tokio::test]
async fn no_store_response_removes_existing_cached_entry() {
    let server = spawn_server(
        |n, request| match n {
            1 => response(
                "200 OK",
                &[
                    ("Content-Type", "application/json"),
                    ("Cache-Control", "max-age=0"),
                    ("ETag", "\"v1\""),
                ],
                r#"{"n":1}"#,
            ),
            2 => response(
                "200 OK",
                &[
                    ("Content-Type", "application/json"),
                    ("Cache-Control", "no-store"),
                ],
                r#"{"n":2}"#,
            ),
            _ => {
                if request.to_ascii_lowercase().contains("if-none-match") {
                    response("304 Not Modified", &[("ETag", "\"v1\"")], "")
                } else {
                    response(
                        "200 OK",
                        &[
                            ("Content-Type", "application/json"),
                            ("Cache-Control", "max-age=60"),
                        ],
                        r#"{"n":3}"#,
                    )
                }
            }
        },
        Duration::ZERO,
    )
    .await;
    let source = TestServer::source();
    let url = server.url("/no-store-clears");

    let first: Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(first["n"], 1);
    let second: Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(second["n"], 2);
    // 旧条目已被 no-store 清除，第三次不应带验证头拿到旧的 304 响应。
    let third: Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(third["n"], 3);
    assert_eq!(server.count(), 3);
}

#[tokio::test]
async fn head_is_cached_separately_from_get() {
    let server = spawn_server(
        |_, request| {
            if request.starts_with("HEAD ") {
                response(
                    "200 OK",
                    &[("Cache-Control", "max-age=60"), ("X-Mode", "head")],
                    "",
                )
            } else {
                response(
                    "200 OK",
                    &[
                        ("Content-Type", "application/json"),
                        ("Cache-Control", "max-age=60"),
                        ("X-Mode", "get"),
                    ],
                    r#"{"v":"get"}"#,
                )
            }
        },
        Duration::ZERO,
    )
    .await;
    let source = TestServer::source();
    let url = server.url("/head");
    let head = RequestOptions::head();

    let first = source.fetch(&url, &head).await.unwrap();
    assert_eq!(first.status.as_u16(), 200);
    assert!(first.text.is_empty());
    assert_eq!(first.headers.get("x-mode").unwrap(), "head");
    let second = source.fetch(&url, &head).await.unwrap();
    assert_eq!(second.headers.get("x-mode").unwrap(), "head");
    assert_eq!(server.count(), 1);

    // HEAD 的缓存不能当 GET 正文返回，GET 仍需单独请求并各自缓存。
    let get: Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(get["v"], "get");
    let cached_get: Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(cached_get["v"], "get");
    assert_eq!(server.count(), 2);
}

#[tokio::test]
async fn responses_without_freshness_headers_use_local_fallback() {
    let server = spawn_server(
        |n, _| {
            response(
                "200 OK",
                &[
                    ("Content-Type", "application/json"),
                    ("Vary", "Accept-Encoding, Origin"),
                ],
                &format!(r#"{{"n":{n}}}"#),
            )
        },
        Duration::ZERO,
    )
    .await;
    let source = TestServer::source();
    let url = server.url("/fallback");
    let first: Value = source.fetch_json(&url).await.unwrap();
    let second: Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(first["n"], 1);
    assert_eq!(second["n"], 1);
    assert_eq!(server.count(), 1);
}

#[tokio::test]
async fn concurrent_requests_share_one_load() {
    let server = spawn_server(
        |n, _| {
            response(
                "200 OK",
                &[("Content-Type", "application/json")],
                &format!(r#"{{"n":{n}}}"#),
            )
        },
        Duration::from_millis(50),
    )
    .await;
    let source = TestServer::source();
    let url = server.url("/coalesce");
    let (first, second) = tokio::join!(
        source.fetch_json::<Value>(&url),
        source.fetch_json::<Value>(&url),
    );
    let first = first.unwrap();
    let second = second.unwrap();
    assert_eq!(first["n"], 1);
    assert_eq!(second["n"], 1);
    assert_eq!(server.count(), 1);
}
