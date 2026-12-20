use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

use dmcl_mirror::{FetchOptions, MirrorPolicy, MirrorSet, Source, set_http_cache_enabled};
use serde_json::Value;

#[tokio::test]
async fn in_flight_request_before_toggle_does_not_fill_new_cache() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (started_tx, started_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let server = tokio::spawn(async move {
        let mut started_tx = Some(started_tx);
        let mut release_rx = Some(release_rx);
        let mut served = 0usize;
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let mut buffer = [0u8; 1024];
            let _ = socket.read(&mut buffer).await;
            served += 1;
            let body = format!(r#"{{"n":{served}}}"#);
            if let Some(tx) = started_tx.take() {
                let _ = tx.send(());
                if let Some(rx) = release_rx.take() {
                    let _ = rx.await;
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nCache-Control: max-age=60\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            if served == 2 {
                break;
            }
        }
    });

    set_http_cache_enabled(true);
    let source = Source::new(
        FetchOptions::default(),
        MirrorSet::new(Vec::new()),
        MirrorPolicy::OfficialFirst,
    );
    let url = format!("http://{addr}/inflight");
    let first_source = source.clone();
    let first_url = url.clone();
    let first_task =
        tokio::spawn(async move { first_source.fetch_json::<Value>(&first_url).await });

    started_rx.await.unwrap();
    set_http_cache_enabled(false);
    set_http_cache_enabled(true);
    release_tx.send(()).unwrap();

    let first = first_task.await.unwrap().unwrap();
    assert_eq!(first["n"], 1);
    // 关闭前发出的请求已完成，但代际已变，不应写入重新开启的缓存。
    let second: Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(second["n"], 2);
    server.await.unwrap();
}
