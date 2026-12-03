use std::cell::Cell;

use lexical_client::parse_markdown::UnexpectedResponse;

use super::*;

/// What the lexical service answers for a document with no snapshot yet.
fn no_content_yet() -> anyhow::Error {
    anyhow::Error::new(UnexpectedResponse {
        status: 404,
        body: r#"{"error":true,"message":"Document not found"}"#.to_owned(),
    })
}

#[tokio::test(start_paused = true)]
async fn a_read_that_finds_no_content_twice_then_succeeds_answers_it() {
    let tries = Cell::new(0);

    let markdown = read_when_ready("new-document", || {
        tries.set(tries.get() + 1);
        let attempt = tries.get();
        async move {
            if attempt <= 2 {
                return Err(no_content_yet());
            }
            Ok("# Notes".to_owned())
        }
    })
    .await
    .unwrap();

    assert_eq!(markdown, "# Notes");
    assert_eq!(tries.get(), 3);
}

#[tokio::test(start_paused = true)]
async fn content_that_never_arrives_is_still_preparing_after_three_seconds() {
    let tries = Cell::new(0);
    let started = tokio::time::Instant::now();

    let failure = read_when_ready("new-document", || {
        tries.set(tries.get() + 1);
        async { Err::<String, _>(no_content_yet()) }
    })
    .await
    .unwrap_err();

    assert!(matches!(failure, ReadFailure::StillPreparing));
    assert_eq!(tries.get(), 6);
    assert_eq!(started.elapsed(), Duration::from_millis(3000));
}

#[tokio::test(start_paused = true)]
async fn any_other_failure_answers_at_once_and_is_not_called_a_new_document() {
    for error in [
        anyhow::anyhow!("connection refused"),
        anyhow::Error::new(UnexpectedResponse {
            status: 500,
            body: "Internal server error".to_owned(),
        }),
    ] {
        let tries = Cell::new(0);
        let started = tokio::time::Instant::now();
        let mut error = Some(error);

        let failure = read_when_ready("old-document", || {
            tries.set(tries.get() + 1);
            let error = error.take().expect("read once");
            async move { Err::<String, _>(error) }
        })
        .await
        .unwrap_err();

        assert!(matches!(failure, ReadFailure::Failed(_)));
        assert_eq!(tries.get(), 1);
        assert_eq!(started.elapsed(), Duration::ZERO);
    }
}

#[tokio::test(start_paused = true)]
async fn a_read_that_works_is_not_delayed() {
    let started = tokio::time::Instant::now();

    let markdown = read_when_ready("ready-document", || async { Ok("ready".to_owned()) })
        .await
        .unwrap();

    assert_eq!(markdown, "ready");
    assert_eq!(started.elapsed(), Duration::ZERO);
}
