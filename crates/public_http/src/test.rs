use std::net::IpAddr;

use super::*;

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

#[test]
fn only_ordinary_public_addresses_pass() {
    for public in [
        "93.184.216.34",
        "1.1.1.1",
        "2606:4700:4700::1111",
        "2002:5db8:d822::1",
    ] {
        assert!(is_public_ip(ip(public)), "{public}");
    }
    for refused in [
        "10.0.0.5",
        "172.18.0.4", // a docker bridge, where the stores live
        "192.168.1.1",
        "127.0.0.1",
        "169.254.169.254", // cloud metadata
        "100.64.0.1",
        "0.0.0.0",
        "0.1.2.3",
        "192.0.0.8",
        "198.18.0.1",
        "203.0.113.10",
        "224.0.0.1",
        "255.255.255.255",
        "240.0.0.1",
        "::1",
        "::",
        "fd00::1",
        "fe80::1",
        "ff02::1",
        "2001:db8::1",
        "2001:0:4136:e378:8000:63bf:3fff:fdd2", // Teredo
        "::ffff:10.0.0.1",
        "::ffff:169.254.169.254",
        "64:ff9b::a9fe:a9fe", // NAT64 of 169.254.169.254
        "2002:a00:1::1",      // 6to4 of 10.0.0.1
        "::10.0.0.1",
        "192.88.99.1",
        "fec0::1",
        "100::1",
        "2001:2::1",
    ] {
        assert!(!is_public_ip(ip(refused)), "{refused}");
    }
}

#[test]
fn literal_hosts_are_checked_before_any_lookup() {
    for ok in ["https://mcp.example.com/mcp", "https://93.184.216.34/mcp"] {
        assert_eq!(check_host(&ok.parse().unwrap()), Ok(()), "{ok}");
    }
    for refused in [
        "https://169.254.169.254/latest/meta-data",
        "https://127.0.0.1:9200/",
        "https://[::1]/",
        "https://[::ffff:a9fe:a9fe]/",
        "https://10.0.0.5/",
    ] {
        assert_eq!(
            check_host(&refused.parse().unwrap()),
            Err(PublicUrlError::NonPublicAddress),
            "{refused}"
        );
    }
}

#[tokio::test]
async fn names_that_resolve_to_local_addresses_are_refused() {
    assert_eq!(
        check_url(&"https://localhost:9200/".parse().unwrap()).await,
        Err(PublicUrlError::NoPublicAddress)
    );
    assert_eq!(
        check_url(&"https://name-that-does-not-exist.invalid/".parse().unwrap()).await,
        Err(PublicUrlError::NoPublicAddress)
    );
}

/// A local server that answers 200, and redirects `/hop` to `target`.
async fn local_server(target: &'static str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0u8; 1024];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]);
            let response = if request.starts_with("GET /hop") {
                format!("HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\n\r\n")
            } else {
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".to_owned()
            };
            let _ = socket.write_all(response.as_bytes()).await;
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn a_public_only_client_never_reaches_a_local_server() {
    let base = local_server("http://127.0.0.1:1/").await;
    let public = PublicHttp::PublicOnly
        .client(reqwest::Client::builder())
        .unwrap();
    // A literal address, a name that resolves locally, and plain http.
    let by_name = base.replace("127.0.0.1", "localhost");
    for url in [base.clone(), by_name] {
        assert!(public.get(&url).send().await.is_err(), "{url}");
    }
    // The same server is reachable when local addresses are allowed.
    let local = PublicHttp::AllowLocal
        .client(reqwest::Client::builder())
        .unwrap();
    assert_eq!(local.get(&base).send().await.unwrap().status(), 200);
}

#[test]
fn redirects_stop_at_refused_addresses_downgrades_and_long_chains() {
    let url = |text: &str| -> Url { text.parse().unwrap() };
    let start = [url("https://mcp.example.com/mcp")];
    let public = PublicHttp::PublicOnly;
    assert!(public.follows(&start, &url("https://auth.example.com/token")));
    for refused in [
        "https://169.254.169.254/latest/meta-data",
        "https://127.0.0.1/",
        "http://auth.example.com/token",
    ] {
        assert!(!public.follows(&start, &url(refused)), "{refused}");
    }
    // A downgrade is refused even where local addresses are allowed.
    assert!(!PublicHttp::AllowLocal.follows(&start, &url("http://127.0.0.1/")));
    let long: Vec<Url> = (0..MAX_REDIRECTS)
        .map(|n| url(&format!("https://hop{n}.example.com/")))
        .collect();
    assert!(!public.follows(&long, &url("https://last.example.com/")));
}

/// Connections a listener has waiting, without blocking.
fn waiting(listener: &tokio::net::TcpListener) -> usize {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    let mut count = 0;
    while let std::task::Poll::Ready(Ok(_)) = listener.poll_accept(&mut cx) {
        count += 1;
    }
    count
}

async fn refused_requests(client: &reqwest::Client, local_port: u16) {
    for url in [
        format!("http://127.0.0.1:{local_port}/"), // a literal refused address, plain http
        "http://mcp.example.com/mcp".to_owned(),   // plain http to a public-looking name
        "https://169.254.169.254/latest/meta-data".to_owned(),
    ] {
        let sent = client
            .get(&url)
            .bearer_auth("a-token-that-must-not-leave")
            .send()
            .await;
        assert!(sent.is_err(), "{url}");
    }
}

#[tokio::test]
async fn a_refused_request_contacts_nothing_not_even_the_local_host() {
    // The refusal proxy's host is resolved by the public-only resolver, so
    // even a name that points at a local listener is never contacted.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let proxy: &'static str = Box::leak(format!("http://localhost:{port}").into_boxed_str());
    // A timeout, because the listener never answers what does reach it.
    let builder = || reqwest::Client::builder().timeout(std::time::Duration::from_secs(2));
    let client = PublicHttp::PublicOnly
        .apply_refusing_to(builder(), proxy)
        .build()
        .unwrap();
    // `send` returns only after its connect attempt, so nothing is in flight.
    refused_requests(&client, port).await;
    assert_eq!(
        waiting(&listener),
        0,
        "a refused request reached the local host"
    );

    // Why the target is a name and not an address: a literal proxy address
    // skips the resolver, and the refused request is delivered to it.
    let leaky: &'static str = Box::leak(format!("http://127.0.0.1:{port}").into_boxed_str());
    let client = PublicHttp::PublicOnly
        .apply_refusing_to(builder(), leaky)
        .build()
        .unwrap();
    refused_requests(&client, port).await;
    assert!(waiting(&listener) > 0, "a literal proxy address is reached");

    // The production target is such a name, and it never resolves.
    assert_eq!(REFUSED_PROXY, "http://refused.invalid:9");
}
