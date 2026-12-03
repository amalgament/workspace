use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;

use bytes::Bytes;

use crate::StaticFileServiceClient;

/// Reads one request's head and body and answers it with `body` as JSON.
/// Returns the head, lowercased.
fn answer(stream: TcpStream, body: &str) -> String {
    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
    let mut head = String::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).expect("read request line");
        if line == "\r\n" || line.is_empty() {
            break;
        }
        head.push_str(&line.to_ascii_lowercase());
    }
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let mut request_body = vec![0; length];
    reader.read_exact(&mut request_body).expect("read body");
    let mut stream = stream;
    write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
    .expect("write response");
    head
}

/// S3 answers a PUT without Content-Length with 411. An empty email
/// attachment once failed that way on every retry, because reqwest sends
/// no Content-Length for an empty body unless it is set.
#[tokio::test]
async fn an_empty_upload_states_its_zero_length() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let reservation = format!(
        r#"{{"upload_url":"{base}/upload","file_location":"{base}/file","id":"00000000-0000-7000-8000-000000000000"}}"#
    );
    let (heads, received) = mpsc::channel();
    std::thread::spawn(move || {
        for (stream, body) in listener.incoming().zip([reservation.as_str(), "{}"]) {
            let head = answer(stream.expect("accept"), body);
            heads.send(head).expect("send head");
        }
    });

    let client = StaticFileServiceClient::new("key".into(), base);
    client
        .put_named_bytes("empty.jpeg", Bytes::new(), "image/jpeg")
        .await
        .expect("upload");

    let _reserve = received.recv().expect("reservation request");
    let upload = received.recv().expect("upload request");
    assert!(upload.starts_with("put /upload"), "{upload}");
    assert!(upload.contains("content-length: 0\r\n"), "{upload}");
}
