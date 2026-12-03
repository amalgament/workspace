use super::*;
use std::io::{Read, Write};

#[tokio::test]
async fn create_token_file_and_revoke_use_expected_rest_shapes() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let cases = [
            (
                "POST /accounts/test/artifacts/namespaces/dev/repos",
                "{\"success\":true,\"result\":{\"name\":\"p-test\",\"remote\":\"https://example.test/p-test\"}}",
            ),
            (
                "POST /accounts/test/artifacts/namespaces/dev/tokens",
                "{\"success\":true,\"result\":{\"id\":\"token_1\",\"plaintext\":\"secret\"}}",
            ),
            (
                "GET /accounts/test/artifacts/namespaces/dev/repos/p-test/file?ref=main&path=README.md",
                "hello",
            ),
            (
                "DELETE /accounts/test/artifacts/namespaces/dev/tokens/token_1",
                "{\"success\":true,\"result\":null}",
            ),
            (
                "GET /accounts/test/artifacts/namespaces/dev/tokens",
                "{\"success\":true,\"result\":[{\"id\":\"mine\",\"repo\":\"p-test\"},{\"id\":\"other\",\"repo\":\"p-other\"}]}",
            ),
        ];
        for (expected, body) in cases {
            let (mut stream, _) = listener.accept().unwrap();
            let mut data = [0u8; 8192];
            let count = stream.read(&mut data).unwrap();
            let request = String::from_utf8_lossy(&data[..count]);
            assert!(request.starts_with(expected), "{request}");
            assert!(
                request
                    .to_ascii_lowercase()
                    .contains("authorization: bearer account-token")
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
        }
    });
    let base = Url::parse(&format!(
        "http://{address}/accounts/test/artifacts/namespaces/"
    ))
    .unwrap();
    let client = ArtifactsRest::with_base(base, "account-token".into()).unwrap();
    assert_eq!(
        client.create_repo("dev", "p-test").await.unwrap(),
        "https://example.test/p-test"
    );
    let token = client.mint_token("dev", "p-test").await.unwrap();
    assert_eq!(token.id, "token_1");
    assert_eq!(
        client
            .read_file("dev", "p-test", "main", "README.md")
            .await
            .unwrap()
            .unwrap(),
        b"hello"
    );
    client.revoke_token("dev", &token.id).await.unwrap();
    assert_eq!(
        client.list_tokens("dev", "p-test").await.unwrap(),
        vec!["mine".to_owned()]
    );
    server.join().unwrap();
}

#[tokio::test]
async fn asynchronous_repo_delete_accepts_empty_202() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut data = [0u8; 4096];
        let count = stream.read(&mut data).unwrap();
        let request = String::from_utf8_lossy(&data[..count]);
        assert!(request.starts_with("DELETE /accounts/test/artifacts/namespaces/dev/repos/p-test"));
        stream
            .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
    });
    let base = Url::parse(&format!(
        "http://{address}/accounts/test/artifacts/namespaces/"
    ))
    .unwrap();
    let client = ArtifactsRest::with_base(base, "account-token".into()).unwrap();
    client.delete_repo("dev", "p-test").await.unwrap();
    server.join().unwrap();
}

#[tokio::test]
async fn calls_time_out_and_file_reads_get_their_longer_limit() {
    // A server that accepts and never answers.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (held_tx, mut held_rx) = tokio::sync::mpsc::unbounded_channel();
    let server = tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            held_tx.send(stream).unwrap();
        }
    });
    let base = Url::parse(&format!(
        "http://{address}/accounts/test/artifacts/namespaces/"
    ))
    .unwrap();
    let timeouts = Timeouts {
        connect: std::time::Duration::from_secs(5),
        request: std::time::Duration::from_millis(200),
        file_read: std::time::Duration::from_millis(900),
    };
    let client = ArtifactsRest::with_timeouts(base, "account-token".into(), timeouts).unwrap();

    let started = std::time::Instant::now();
    // RepoToken has no Debug (it holds a secret), so no unwrap_err.
    let Err(error) = client.mint_token("dev", "p-test").await else {
        panic!("a hung server must time out");
    };
    let elapsed = started.elapsed();
    assert!(matches!(error, Error::Artifacts(_)), "{error:?}");
    assert!(!error.to_string().contains("account-token"));
    assert!(
        elapsed >= timeouts.request && elapsed < timeouts.file_read,
        "{elapsed:?}"
    );

    let started = std::time::Instant::now();
    let error = client
        .read_file("dev", "p-test", "main", "README.md")
        .await
        .unwrap_err();
    let elapsed = started.elapsed();
    assert!(matches!(error, Error::Artifacts(_)), "{error:?}");
    assert!(
        elapsed >= timeouts.file_read && elapsed < std::time::Duration::from_secs(5),
        "{elapsed:?}"
    );

    assert!(held_rx.recv().await.is_some());
    server.abort();
}

#[test]
fn production_limits_follow_the_rule() {
    let timeouts = Timeouts::default();
    assert_eq!(timeouts.connect, std::time::Duration::from_secs(5));
    assert_eq!(timeouts.request, std::time::Duration::from_secs(30));
    assert!(timeouts.file_read > timeouts.request);
}

/// A read token asks Artifacts for the read scope, never write, for the one
/// repository named.
#[tokio::test]
async fn read_token_asks_for_read_scope_on_one_repo() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut data = [0u8; 8192];
        // Headers and body can arrive in more than one read.
        while !String::from_utf8_lossy(&request).contains("\"ttl\"") {
            let count = stream.read(&mut data).unwrap();
            if count == 0 {
                break;
            }
            request.extend_from_slice(&data[..count]);
        }
        let request = String::from_utf8_lossy(&request).into_owned();
        let body = "{\"success\":true,\"result\":{\"id\":\"read_1\",\"plaintext\":\"secret\"}}";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).unwrap();
        request
    });
    let base = Url::parse(&format!(
        "http://{address}/accounts/test/artifacts/namespaces/"
    ))
    .unwrap();
    let client = ArtifactsRest::with_base(base, "account-token".into()).unwrap();
    let token = client.mint_read_token("dev", "p-test").await.unwrap();
    assert_eq!(token.id, "read_1");
    let request = server.join().unwrap();
    assert!(
        request.starts_with("POST /accounts/test/artifacts/namespaces/dev/tokens"),
        "{request}"
    );
    assert!(request.contains("\"scope\":\"read\""), "{request}");
    assert!(request.contains("\"repo\":\"p-test\""), "{request}");
    assert!(!request.contains("\"write\""), "{request}");
}
