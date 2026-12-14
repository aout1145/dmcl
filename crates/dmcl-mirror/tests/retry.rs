//! 本地 HTTP 测试服务器：`Fetcher` 的候选轮换、退避与限流处理。

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use dmcl_mirror::{FetchOptions, Fetcher, RequestOptions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// 按脚本依次返回原始 HTTP 响应；脚本用完后重复最后一条。
struct ScriptedServer {
    addr: SocketAddr,
    requests: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for ScriptedServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl ScriptedServer {
    async fn start(responses: Vec<Vec<u8>>) -> Self {
        assert!(!responses.is_empty());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let responses = Arc::new(responses);
        let requests = Arc::new(AtomicUsize::new(0));

        let task = {
            let requests = requests.clone();
            tokio::spawn(async move {
                loop {
                    let Ok((mut stream, _)) = listener.accept().await else {
                        break;
                    };
                    let responses = responses.clone();
                    let requests = requests.clone();
                    tokio::spawn(async move {
                        if read_request(&mut stream).await.is_none() {
                            return;
                        }
                        let index = requests.fetch_add(1, Ordering::SeqCst);
                        let response = &responses[index.min(responses.len() - 1)];
                        let _ = stream.write_all(response).await;
                        let _ = stream.flush().await;
                    });
                }
            })
        };

        Self {
            addr,
            requests,
            task,
        }
    }

    fn url(&self) -> String {
        format!("http://{}/meta.json", self.addr)
    }

    fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}

async fn read_request(stream: &mut TcpStream) -> Option<()> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let read = match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => return None,
            Ok(read) => read,
        };
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
            return Some(());
        }
        if buffer.len() > 64 * 1024 {
            return None;
        }
    }
}

fn http_response(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut response = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        response.push_str(&format!("{name}: {value}\r\n"));
    }
    response.push_str("\r\n");
    let mut response = response.into_bytes();
    response.extend_from_slice(body);
    response
}

fn fetcher(base: Duration, max: Duration, retries: u32) -> Fetcher {
    Fetcher::new(FetchOptions {
        max_retries: retries,
        retry_base_delay: base,
        retry_max_delay: max,
        ..FetchOptions::default()
    })
}

/// 取响应正文；用例只关心成功与否和文本。
async fn fetch_text(fetcher: &Fetcher, candidates: &[String]) -> anyhow::Result<String> {
    Ok(fetcher
        .fetch_with(candidates, &RequestOptions::default())
        .await?
        .text)
}

#[tokio::test]
async fn a_429_response_honours_retry_after() {
    let server = ScriptedServer::start(vec![
        http_response("429 Too Many Requests", &[("Retry-After", "1")], b""),
        http_response("200 OK", &[], b"{}"),
    ])
    .await;

    // 指数退避故意设得比 Retry-After 短：确认等的是响应头。
    let fetcher = fetcher(Duration::from_millis(10), Duration::from_millis(10), 1);
    let started = Instant::now();
    assert_eq!(fetch_text(&fetcher, &[server.url()]).await.unwrap(), "{}");
    assert!(
        started.elapsed() >= Duration::from_millis(900),
        "应当等待 Retry-After 给出的 1 秒"
    );
    assert_eq!(server.requests(), 2);
}

#[tokio::test]
async fn bmclapi_rate_limit_header_is_used_when_retry_after_is_missing() {
    let server = ScriptedServer::start(vec![
        http_response("429 Too Many Requests", &[("retry-after-short", "0")], b""),
        http_response("200 OK", &[], b"{}"),
    ])
    .await;

    // 如果没读到 bmclapi 的限流头，就会退避 5 秒。
    let fetcher = fetcher(Duration::from_secs(5), Duration::from_secs(5), 1);
    let started = Instant::now();
    assert_eq!(fetch_text(&fetcher, &[server.url()]).await.unwrap(), "{}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "retry-after-short 应当覆盖指数退避"
    );
    assert_eq!(server.requests(), 2);
}

#[tokio::test]
async fn transient_errors_back_off_exponentially() {
    let server =
        ScriptedServer::start(vec![http_response("500 Internal Server Error", &[], b"")]).await;

    let fetcher = fetcher(Duration::from_millis(100), Duration::from_secs(10), 2);
    let started = Instant::now();
    fetch_text(&fetcher, &[server.url()]).await.unwrap_err();
    // 第 1 次重试等 100ms，第 2 次等 200ms。
    assert!(
        started.elapsed() >= Duration::from_millis(280),
        "两次重试必须按指数退避等待"
    );
    assert_eq!(server.requests(), 3);
}

#[tokio::test]
async fn the_next_candidate_is_tried_after_a_failure() {
    let failing =
        ScriptedServer::start(vec![http_response("500 Internal Server Error", &[], b"")]).await;
    let working = ScriptedServer::start(vec![http_response("200 OK", &[], b"{}")]).await;

    let fetcher = fetcher(Duration::from_millis(1), Duration::from_millis(1), 1);
    assert_eq!(
        fetch_text(&fetcher, &[failing.url(), working.url()])
            .await
            .unwrap(),
        "{}"
    );
    assert_eq!(failing.requests(), 1);
    assert_eq!(working.requests(), 1);
}

#[tokio::test]
async fn a_long_rate_limit_switches_to_the_next_candidate_without_waiting() {
    let limited = ScriptedServer::start(vec![http_response(
        "429 Too Many Requests",
        &[("retry-after-short", "60")],
        b"",
    )])
    .await;
    let working = ScriptedServer::start(vec![http_response("200 OK", &[], b"{}")]).await;

    let fetcher = fetcher(Duration::from_secs(5), Duration::from_secs(5), 1);
    let started = Instant::now();
    assert_eq!(
        fetch_text(&fetcher, &[limited.url(), working.url()])
            .await
            .unwrap(),
        "{}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "等待时间太长时应当立刻换源，而不是先等 60 秒"
    );
    assert_eq!(limited.requests(), 1);
    assert_eq!(working.requests(), 1);
}

#[tokio::test]
async fn an_empty_candidate_list_is_an_error() {
    let fetcher = fetcher(Duration::from_millis(1), Duration::from_millis(1), 0);
    assert!(fetch_text(&fetcher, &[]).await.is_err());
}
