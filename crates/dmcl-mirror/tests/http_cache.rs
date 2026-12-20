use tokio::io::{AsyncReadExt, AsyncWriteExt};

use dmcl_mirror::{FetchOptions, MirrorPolicy, MirrorSet, Source, set_http_cache_enabled};

#[tokio::test]
async fn switching_http_cache_off_clears_entries_and_bypasses_cache() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut served = 0;
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buffer = [0u8; 1024];
            let _ = socket.read(&mut buffer).await;
            served += 1;
            let body = format!(r#"{{"n":{served}}}"#);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            if served == 4 {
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
    let url = format!("http://{addr}/switch");

    let first: serde_json::Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(first["n"], 1);
    let cached: serde_json::Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(cached["n"], 1);

    set_http_cache_enabled(false);
    let fresh_one: serde_json::Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(fresh_one["n"], 2);
    let fresh_two: serde_json::Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(fresh_two["n"], 3);

    set_http_cache_enabled(true);
    let refilled: serde_json::Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(refilled["n"], 4);
    let cached_again: serde_json::Value = source.fetch_json(&url).await.unwrap();
    assert_eq!(cached_again["n"], 4);

    server.await.unwrap();
}
