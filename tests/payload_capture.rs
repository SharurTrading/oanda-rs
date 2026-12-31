// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Exact payload capture for REST responses and streams, over loopback.
// Assertions and fixture setup intentionally fail fast in tests; production paths return errors.
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "test setup and assertions fail immediately with fixture context"
)]

use oanda_client::{
    AccountID, Client, Environment, Error, Operation, OperationError, Payload, PayloadCompleteness,
    PayloadEvent, PayloadReceiver, Supplied, account::ConfigureAccountBody, trade::CloseTradeBody,
};
use std::{fmt::Write as _, time::Duration};
use tokio::{io::AsyncWriteExt, net::TcpListener};
use url::Url;

mod support;
use support::{
    fixture_client, held_stream, http, keepalive_server, read_request, server, servers, unblocked,
};

const LARGE: usize = 64 * 1024 * 1024;
const MAX_RECORD: usize = 1024 * 1024;
const SUMMARY_PATH: &str = "/v3/accounts/101-001-1-001/summary";
const HEARTBEAT: &str = r#"{"type":"HEARTBEAT","lastTransactionID":"7","unmodelled":1.50,"time":"2024-01-02T03:04:05.000000001Z"}"#;

fn account() -> AccountID {
    AccountID::new("101-001-1-001").expect("fixture account")
}

fn alias() -> ConfigureAccountBody {
    ConfigureAccountBody {
        alias: Some("request-body-text".into()),
        margin_rate: None,
    }
}

/// A keep-alive response with a request id.
fn reply(status: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nRequestID: 42-fixture\r\nX-Other: response-header-text\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// A finite chunked stream whose HTTP chunks are exactly `chunks`.
fn chunked(chunks: &[&[u8]]) -> Vec<u8> {
    let mut response =
        b"HTTP/1.1 200 OK\r\nRequestID: stream-fixture\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
            .to_vec();
    for chunk in chunks {
        response.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        response.extend_from_slice(chunk);
        response.extend_from_slice(b"\r\n");
    }
    response.extend_from_slice(b"0\r\n\r\n");
    response
}

fn next(receiver: &mut PayloadReceiver) -> Payload {
    match receiver.try_recv() {
        Some(PayloadEvent::Payload(payload)) => payload,
        other => panic!("expected a payload: {other:?}"),
    }
}

fn assert_empty(receiver: &mut PayloadReceiver) {
    let event = receiver.try_recv();
    assert!(event.is_none(), "unexpected {event:?}");
}

fn is_ambiguous<T, R>(result: &Result<T, OperationError<R>>) -> bool {
    matches!(
        result,
        Err(OperationError::Client(Error::AmbiguousMutation { .. }))
    )
}

fn is_fenced<T, R>(result: &Result<T, OperationError<R>>) -> bool {
    matches!(
        result,
        Err(OperationError::Client(Error::ReconciliationRequired { .. }))
    )
}

#[tokio::test]
async fn a_success_body_keeps_unmodelled_fields_and_number_spelling_byte_for_byte() {
    let body = "{ \"account\" : {\"balance\":\"1.500\", \"brandNew\": 1.0E+2},\n \"lastTransactionID\":\"9\" }";
    let (url, task) = server(reply("200 OK", body)).await;
    let (client, mut payloads) = fixture_client(url)
        .with_payload_capture(LARGE)
        .expect("capture");
    let response = client.account_summary(&account()).await.expect("summary");
    let payload = next(&mut payloads);
    assert_eq!(payload.body(), body.as_bytes());
    assert_eq!(payload.completeness(), PayloadCompleteness::Complete);
    assert_eq!(payload.operation(), Operation::AccountSummary);
    assert_eq!(payload.path(), SUMMARY_PATH);
    assert_eq!(payload.status(), 200);
    assert_eq!(payload.request_id(), &response.request_id);
    assert_eq!(
        payload.request_id().decoded().expect("request id").as_str(),
        "42-fixture"
    );
    assert_eq!(payload.stream_position(), None);
    assert_eq!(payload.into_body(), body.as_bytes());
    assert_empty(&mut payloads);
    task.await.expect("server");
}

#[tokio::test]
async fn rejection_bodies_are_delivered_whether_or_not_they_decode() {
    let readable = r#"{"errorCode":"NOPE","errorMessage":"no","extra":[1.10]}"#;
    let (url, task) = keepalive_server(vec![
        reply("400 Bad Request", readable),
        reply("404 Not Found", "<html>edge</html>"),
        reply("403 Forbidden", ""),
    ])
    .await;
    let (client, mut payloads) = fixture_client(url)
        .with_payload_capture(LARGE)
        .expect("capture");
    for (status, body) in [(400, readable), (404, "<html>edge</html>"), (403, "")] {
        let result = client.configure_account(&account(), &alias()).await;
        assert!(
            matches!(&result, Err(OperationError::Rejected { status: s, .. }) if *s == status),
            "{result:?}"
        );
        let payload = next(&mut payloads);
        assert_eq!(payload.status(), status);
        assert_eq!(payload.body(), body.as_bytes());
        assert_eq!(payload.completeness(), PayloadCompleteness::Complete);
    }
    assert_empty(&mut payloads);
    task.await.expect("server");
}

#[tokio::test]
async fn an_undecodable_mutation_reply_is_delivered_and_still_fences_every_handle() {
    let (url, task) = keepalive_server(vec![
        reply("200 OK", "not json"),
        reply("200 OK", "{}"),
        reply("200 OK", "also not json"),
        reply("200 OK", "{}"),
    ])
    .await;
    let original = fixture_client(url);
    let (capturing, mut payloads) = original.with_payload_capture(LARGE).expect("capture");

    let result = capturing.configure_account(&account(), &alias()).await;
    assert!(is_ambiguous(&result), "{result:?}");
    assert_eq!(next(&mut payloads).body(), b"not json");
    assert!(is_fenced(
        &original.configure_account(&account(), &alias()).await
    ));
    original
        .acknowledge_reconciliation(&account())
        .expect("acknowledge");
    capturing
        .configure_account(&account(), &alias())
        .await
        .expect("unfenced through the original");
    assert_eq!(next(&mut payloads).body(), b"{}");

    let result = original.configure_account(&account(), &alias()).await;
    assert!(is_ambiguous(&result), "{result:?}");
    assert!(is_fenced(
        &capturing.configure_account(&account(), &alias()).await
    ));
    capturing
        .acknowledge_reconciliation(&account())
        .expect("acknowledge");
    original
        .configure_account(&account(), &alias())
        .await
        .expect("unfenced through the capture");
    // The original handle's own replies are not captured.
    assert_empty(&mut payloads);
    task.await.expect("server");
}

#[tokio::test]
async fn unread_redirect_and_rate_limit_bodies_are_marked_and_not_read() {
    let (url, task) = keepalive_server(vec![
        reply("302 Found", ""),
        // The promised body never arrives, so reading it would fail or time out.
        b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 500\r\n\r\n".to_vec(),
    ])
    .await;
    let (client, mut payloads) = fixture_client(url)
        .with_payload_capture(LARGE)
        .expect("capture");
    let result = client.configure_account(&account(), &alias()).await;
    assert!(
        matches!(
            result,
            Err(OperationError::Client(Error::Redirected { .. }))
        ),
        "{result:?}"
    );
    let result = client.configure_account(&account(), &alias()).await;
    assert!(
        matches!(
            result,
            Err(OperationError::Client(Error::ProviderRateLimited { .. }))
        ),
        "{result:?}"
    );
    for status in [302, 429] {
        let payload = next(&mut payloads);
        assert_eq!(payload.status(), status);
        assert_eq!(payload.completeness(), PayloadCompleteness::NotRead);
        assert_eq!(payload.body(), b"");
    }
    assert_empty(&mut payloads);
    task.await.expect("server");
}

#[tokio::test]
async fn an_oversized_body_delivers_only_the_prefix_within_the_limit() {
    let (url, task) = server(reply("200 OK", "0123456789abcdef")).await;
    let client = Client::builder(Environment::Practice, "fixture-secret")
        .endpoints(url.clone(), url)
        .max_response_bytes(10)
        .build()
        .expect("client");
    let (client, mut payloads) = client.with_payload_capture(LARGE).expect("capture");
    let result = client.configure_account(&account(), &alias()).await;
    assert!(is_ambiguous(&result), "{result:?}");
    let payload = next(&mut payloads);
    assert_eq!(payload.completeness(), PayloadCompleteness::TooLarge);
    assert_eq!(payload.body(), b"0123456789");
    task.await.expect("server");
}

#[tokio::test]
async fn a_body_cut_short_delivers_what_arrived() {
    let (url, task) = server(
        b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{\"last".to_vec(),
    )
    .await;
    let (client, mut payloads) = fixture_client(url)
        .with_payload_capture(LARGE)
        .expect("capture");
    let result = client.configure_account(&account(), &alias()).await;
    assert!(is_ambiguous(&result), "{result:?}");
    let payload = next(&mut payloads);
    assert_eq!(payload.completeness(), PayloadCompleteness::Interrupted);
    assert_eq!(payload.body(), b"{\"last");
    task.await.expect("server");
}

#[tokio::test]
async fn a_cancelled_call_delivers_what_arrived_and_stays_fenced() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = Url::parse(&format!(
        "http://{}/",
        listener.local_addr().expect("address")
    ))
    .expect("URL");
    let (written, writes) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        read_request(&mut socket, &mut Vec::new())
            .await
            .expect("request");
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{\"last")
            .await
            .expect("partial body");
        written.send(()).expect("test waits for the write");
        std::future::pending::<()>().await;
    });
    let client = fixture_client(url);
    let (capturing, mut payloads) = client.with_payload_capture(LARGE).expect("capture");
    let (id, body) = (account(), alias());
    let settled = async {
        writes.await.expect("server wrote");
        // The bytes are already in the local socket; let the client's tasks read them.
        for _ in 0..10_000 {
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        biased;
        result = capturing.configure_account(&id, &body) => panic!("finished: {result:?}"),
        () = settled => {}
    }
    let payload = next(&mut payloads);
    assert_eq!(payload.completeness(), PayloadCompleteness::Abandoned);
    assert_eq!(payload.body(), b"{\"last");
    assert!(is_fenced(&client.configure_account(&id, &body).await));
    server.abort();
}

#[test]
fn a_full_queue_neither_delays_nor_fails_a_mutation_and_marks_the_loss_in_place() {
    unblocked(|| async {
        let large = format!("{{\"padding\":\"{}\"}}", "x".repeat(4000));
        let (url, task) = keepalive_server(vec![
            reply("200 OK", r#"{"accounts":[]}"#),
            reply("200 OK", &large),
            reply("200 OK", r#"{"accounts":[ ]}"#),
        ])
        .await;
        // Room for both small replies but not for the mutation's.
        let (client, mut payloads) = fixture_client(url)
            .with_payload_capture(2048)
            .expect("capture");
        client.list_accounts().await.expect("first read");
        // Nothing drains the queue here, so a call that waited for room would never return.
        client
            .configure_account(&account(), &alias())
            .await
            .expect("mutation succeeds");
        client.list_accounts().await.expect("second read");
        assert_eq!(next(&mut payloads).body(), br#"{"accounts":[]}"#);
        let Some(PayloadEvent::Lost(loss)) = payloads.try_recv() else {
            panic!("the lost mutation reply must be reported between the reads");
        };
        assert_eq!(loss.payloads, 1);
        assert_eq!(loss.bytes, u64::try_from(large.len()).expect("length"));
        assert_eq!(next(&mut payloads).body(), br#"{"accounts":[ ]}"#);
        assert_empty(&mut payloads);
        task.await.expect("server");
    });
}

#[tokio::test]
async fn stream_records_arrive_exact_and_in_order_across_chunk_boundaries() {
    let undecodable = r#"{"type":"TRADE_SURPRISE" broken"#;
    let text = format!("{HEARTBEAT}\r\n\r\n{undecodable}\n{HEARTBEAT}\n{{\"type\":");
    let bytes = text.as_bytes();
    let chunks: Vec<&[u8]> = bytes.chunks(7).collect();
    let (url, task) = servers(vec![chunked(&chunks), chunked(&[HEARTBEAT.as_bytes()])]).await;
    let (client, mut payloads) = fixture_client(url)
        .with_payload_capture(LARGE)
        .expect("capture");
    let mut stream = client
        .stream_transactions(&account())
        .await
        .expect("stream");
    assert_empty(&mut payloads);
    for (record, expected) in [HEARTBEAT, undecodable, HEARTBEAT].into_iter().enumerate() {
        let event = stream.next_event().await.expect("event");
        if record == 1 {
            assert!(
                matches!(event, Err(Error::StreamRecordLoss { .. })),
                "{event:?}"
            );
        } else {
            event.expect("heartbeat");
        }
        let payload = next(&mut payloads);
        assert_eq!(payload.body(), expected.as_bytes());
        assert_eq!(payload.completeness(), PayloadCompleteness::Complete);
        assert_eq!(payload.operation(), Operation::StreamTransactions);
        assert_eq!(
            payload.path(),
            "/v3/accounts/101-001-1-001/transactions/stream"
        );
        assert_eq!(payload.status(), 200);
        assert!(
            matches!(payload.request_id(), Supplied::Decoded(id) if id.as_str() == "stream-fixture")
        );
        let position = payload.stream_position().expect("stream position");
        assert_eq!(position.generation, 1);
        assert_eq!(position.record, u64::try_from(record).expect("index"));
    }
    assert!(matches!(
        stream.next_event().await,
        Some(Err(Error::Transport(_)))
    ));
    let tail = next(&mut payloads);
    assert_eq!(tail.body(), br#"{"type":"#);
    assert_eq!(tail.completeness(), PayloadCompleteness::Interrupted);
    assert_eq!(tail.stream_position().expect("position").record, 3);
    drop(stream);
    assert_empty(&mut payloads);

    let mut reopened = client
        .stream_transactions(&account())
        .await
        .expect("reopened stream");
    assert!(reopened.next_event().await.expect("ended").is_err());
    let position = next(&mut payloads).stream_position().expect("position");
    assert_eq!((position.generation, position.record), (2, 0));
    task.await.expect("server");
}

#[tokio::test]
async fn an_oversized_record_delivers_only_the_prefix_within_the_limit() {
    let mut bytes = format!("{HEARTBEAT}\n").into_bytes();
    bytes.extend(std::iter::repeat_n(b'x', MAX_RECORD + 5));
    let server = held_stream(&bytes).await;
    let (client, mut payloads) = fixture_client(server.url.clone())
        .with_payload_capture(LARGE)
        .expect("capture");
    let mut stream = client
        .stream_transactions(&account())
        .await
        .expect("stream");
    stream.next_event().await.expect("event").expect("record");
    assert_eq!(next(&mut payloads).body(), HEARTBEAT.as_bytes());
    assert!(matches!(
        stream.next_event().await,
        Some(Err(Error::ResponseTooLarge))
    ));
    let payload = next(&mut payloads);
    assert_eq!(payload.completeness(), PayloadCompleteness::TooLarge);
    assert_eq!(payload.body().len(), MAX_RECORD);
    assert!(payload.body().iter().all(|byte| *byte == b'x'));
    drop(stream);
    assert_empty(&mut payloads);
    server.closed.await.expect("server");
}

#[test]
fn an_undrained_stream_keeps_delivering_typed_events_and_reports_its_gap() {
    unblocked(|| async {
        let mut text = String::new();
        for id in 0..500 {
            writeln!(
                text,
                r#"{{"type":"HEARTBEAT","lastTransactionID":"{id}","time":"2024-01-02T03:04:05Z"}}"#
            )
            .expect("write");
        }
        let (url, task) = server(chunked(&[text.as_bytes()])).await;
        let (client, mut payloads) = fixture_client(url)
            .with_payload_capture(4096)
            .expect("capture");
        let mut stream = client
            .stream_transactions(&account())
            .await
            .expect("stream");
        for _ in 0..500 {
            stream.next_event().await.expect("event").expect("record");
        }
        let mut kept = 0;
        let loss = loop {
            match payloads.try_recv().expect("payload or loss") {
                PayloadEvent::Payload(payload) => {
                    assert_eq!(payload.stream_position().expect("position").record, kept);
                    kept += 1;
                }
                PayloadEvent::Lost(loss) => break loss,
                other => panic!("unexpected {other:?}"),
            }
        };
        assert!(kept > 0);
        assert_eq!(kept + loss.payloads, 500);
        assert_empty(&mut payloads);
        task.await.expect("server");
    });
}

#[tokio::test]
async fn refused_stream_opens_are_delivered_without_a_stream_position() {
    let body = r#"{"errorMessage":"no stream","extra":1}"#;
    let (url, task) = servers(vec![
        http("403 Forbidden", "application/json", body),
        http("307 Temporary Redirect", "text/plain", "moved"),
    ])
    .await;
    let (client, mut payloads) = fixture_client(url)
        .with_payload_capture(LARGE)
        .expect("capture");
    let query = oanda_client::pricing::StreamPricingQuery {
        instruments: vec![oanda_client::InstrumentName::new("EUR_USD").expect("instrument")],
        snapshot: None,
        include_home_conversions: None,
    };
    for (status, expected, completeness) in [
        (403, body, PayloadCompleteness::Complete),
        (307, "", PayloadCompleteness::NotRead),
    ] {
        assert!(client.stream_pricing(&account(), &query).await.is_err());
        let payload = next(&mut payloads);
        assert_eq!(payload.operation(), Operation::StreamPricing);
        assert_eq!(payload.path(), "/v3/accounts/101-001-1-001/pricing/stream");
        assert_eq!(payload.status(), status);
        assert_eq!(payload.body(), expected.as_bytes());
        assert_eq!(payload.completeness(), completeness);
        assert_eq!(payload.stream_position(), None);
    }
    assert_empty(&mut payloads);
    task.await.expect("server");
}

#[tokio::test]
async fn pagination_payloads_name_the_page_without_its_query() {
    let (url, task) = server(reply("200 OK", "{}")).await;
    let (client, mut payloads) = fixture_client(url.clone())
        .with_payload_capture(LARGE)
        .expect("capture");
    let page = url
        .join("/v3/accounts/101-001-1-001/transactions/idrange?from=1&to=2")
        .expect("page");
    client
        .fetch_page::<serde_json::Value>(&page)
        .await
        .expect("page");
    let payload = next(&mut payloads);
    assert_eq!(payload.operation(), Operation::FetchPage);
    assert_eq!(
        payload.path(),
        "/v3/accounts/101-001-1-001/transactions/idrange"
    );
    assert!(task.await.expect("server").contains("?from=1&to=2"));
}

#[tokio::test]
async fn payloads_hold_no_token_request_body_or_other_response_header() {
    let (rest, rest_task) = server(reply("200 OK", "{}")).await;
    let (stream, stream_task) =
        server(chunked(&[format!("{HEARTBEAT}\nnot json\n").as_bytes()])).await;
    let client = Client::builder(Environment::Practice, "fixture-secret")
        .endpoints(rest, stream)
        .build()
        .expect("client");
    let (client, mut payloads) = client.with_payload_capture(LARGE).expect("capture");
    client
        .configure_account(&account(), &alias())
        .await
        .expect("mutation");
    let mut stream = client
        .stream_transactions(&account())
        .await
        .expect("stream");
    while stream.next_event().await.is_some() {}
    let mut seen = 0;
    while let Some(event) = payloads.try_recv() {
        let mut text = format!("{event:?} {payloads:?} {client:?}");
        if let PayloadEvent::Payload(payload) = event {
            write!(
                text,
                " {} {:?} {} {}",
                payload.path(),
                payload.request_id(),
                payload.operation().as_str(),
                String::from_utf8_lossy(payload.body())
            )
            .expect("write");
        }
        for private in [
            "fixture-secret",
            "Bearer",
            "request-body-text",
            "response-header-text",
        ] {
            assert!(!text.contains(private), "{private} in {text}");
        }
        seen += 1;
    }
    assert_eq!(seen, 3);
    // The server did receive both, so the search above can find what it looks for.
    let request = rest_task.await.expect("server");
    assert!(request.contains("Bearer fixture-secret") && request.contains("request-body-text"));
    stream_task.await.expect("server");
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    Off,
    On,
    Full,
    ReceiverDropped,
}

/// Every typed outcome and every request of one fixed set of calls.
async fn observed(mode: Mode) -> Vec<String> {
    let (rest, rest_task) = keepalive_server(vec![
        reply("200 OK", r#"{"lastTransactionID":"9","brandNew":1.0}"#),
        reply(
            "400 Bad Request",
            r#"{"errorCode":"NOPE","errorMessage":"no"}"#,
        ),
        reply("401 Unauthorized", "<html>"),
        reply("200 OK", "not json"),
        reply("503 Service Unavailable", "{}"),
        reply("302 Found", ""),
        reply("200 OK", "{}"),
        b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 30\r\nContent-Length: 0\r\n\r\n".to_vec(),
    ])
    .await;
    let records = format!("{HEARTBEAT}\nnot json\n{HEARTBEAT}\n{{\"tail");
    let (stream, stream_task) = server(chunked(&[records.as_bytes()])).await;
    let hosts = [rest.clone(), stream.clone()];
    let mut client = Client::builder(Environment::Practice, "fixture-secret")
        .endpoints(rest, stream)
        .timeout(Duration::from_secs(5))
        .build()
        .expect("client");
    let mut receiver = None;
    if mode != Mode::Off {
        let limit = if mode == Mode::Full { 1 } else { LARGE };
        let (capturing, payloads) = client.with_payload_capture(limit).expect("capture");
        client = capturing;
        receiver = (mode != Mode::ReceiverDropped).then_some(payloads);
    }
    let id = account();
    let trade = oanda_client::TradeSpecifier::new("20").expect("trade");
    let close = CloseTradeBody { units: None };
    let mut seen = vec![format!("{:?}", client.account_summary(&id).await)];
    // Rejected twice, then undecodable, so a configuration change is refused locally.
    for _ in 0..3 {
        seen.push(format!(
            "{:?}",
            client.close_trade(&id, &trade, &close).await
        ));
    }
    seen.push(format!(
        "{:?}",
        client.configure_account(&id, &alias()).await
    ));
    client.acknowledge_reconciliation(&id).expect("acknowledge");
    // An uncertain status, then its fence.
    for _ in 0..2 {
        seen.push(format!(
            "{:?}",
            client.configure_account(&id, &alias()).await
        ));
    }
    client.acknowledge_reconciliation(&id).expect("acknowledge");
    let mut stream = client.stream_transactions(&id).await.expect("stream");
    // The cooldown blocks new starts but leaves an established stream readable.
    for _ in 0..4 {
        seen.push(format!(
            "{:?}",
            client.configure_account(&id, &alias()).await
        ));
    }
    while let Some(event) = stream.next_event().await {
        seen.push(format!("{event:?}"));
    }
    drop(stream);
    if let Some(mut payloads) = receiver {
        let mut delivered = 0;
        let mut missing = 0;
        while let Some(event) = payloads.try_recv() {
            match event {
                PayloadEvent::Payload(_) => delivered += 1,
                PayloadEvent::Lost(loss) => missing += loss.payloads,
                other => panic!("unexpected {other:?}"),
            }
        }
        // Eight REST replies, three records and a tail.
        let expected = if mode == Mode::Full { (0, 12) } else { (12, 0) };
        assert_eq!((delivered, missing), expected);
    }
    seen.extend(rest_task.await.expect("REST server"));
    seen.push(stream_task.await.expect("stream server"));
    // Only the ephemeral loopback ports differ between runs.
    for text in &mut seen {
        for host in &hosts {
            let port = host.port().expect("port").to_string();
            *text = text.replace(&format!("127.0.0.1:{port}"), "loopback");
        }
    }
    seen
}

#[test]
fn results_errors_fences_and_requests_are_the_same_with_and_without_capture() {
    unblocked(|| async {
        let off = observed(Mode::Off).await;
        let outcomes = [
            "ApiResponse",
            "Rejected { status: 400",
            "Rejected { status: 401",
            "AmbiguousMutation",
            "ReconciliationRequired",
            "AmbiguousMutation",
            "ReconciliationRequired",
            "Redirected",
            "ApiResponse",
            "ProviderRateLimited",
            "RateLimited",
            "Heartbeat",
            "StreamRecordLoss",
            "Heartbeat",
            "Transport",
        ];
        assert_eq!(off.len(), outcomes.len() + 8 + 1);
        for (seen, expected) in off.iter().zip(outcomes) {
            assert!(seen.contains(expected), "{expected} in {seen}");
        }
        for mode in [Mode::On, Mode::Full, Mode::ReceiverDropped] {
            assert_eq!(observed(mode).await, off, "{mode:?}");
        }
    });
}

#[tokio::test]
async fn a_stream_429_blocks_sibling_mutations_without_waiting_for_the_body() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = Url::parse(&format!(
        "http://{}/",
        listener.local_addr().expect("address")
    ))
    .expect("URL");
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        read_request(&mut socket, &mut Vec::new())
            .await
            .expect("request");
        socket.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRequestID: stream-429\r\nRetry-After: 30\r\nContent-Length: 2\r\n\r\n").await.expect("headers");
        std::future::pending::<()>().await;
    });
    let owner = oanda_client::Admission::new();
    let client = support::fixture_client_with(&url, "first", owner.clone());
    let sibling = support::fixture_client_with(&url, "second", owner);
    let (capturing, mut payloads) = client.with_payload_capture(LARGE).expect("capture");
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        capturing.stream_transactions(&account()),
    )
    .await
    .expect("headers suffice");
    let Err(Error::ProviderRateLimited { diagnostics }) = result else {
        panic!("expected a stream rate refusal")
    };
    assert_eq!(
        diagnostics
            .request_id
            .decoded()
            .expect("request ID")
            .as_str(),
        "stream-429"
    );
    let payload = next(&mut payloads);
    assert_eq!(payload.status(), 429);
    assert_eq!(payload.request_id(), &diagnostics.request_id);
    assert_eq!(payload.completeness(), PayloadCompleteness::NotRead);
    assert_eq!(payload.body(), b"");
    for handle in [client, sibling] {
        assert!(matches!(
            handle.configure_account(&account(), &alias()).await,
            Err(OperationError::Client(Error::RateLimited))
        ));
    }
    task.abort();
}
