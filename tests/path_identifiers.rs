// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Which request path each identifier produces, and which identifiers are refused unsent.
// Assertions and fixture setup intentionally fail fast in tests; production paths return errors.
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "test setup and assertions fail immediately with fixture context"
)]
use oanda_client::{
    AccountID, ApiResponse, Client, Error, InstrumentName, InvalidIdKind, OperationError,
    OrderSpecifier, TradeSpecifier, TransactionID,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
mod support;
use support::{fixture_client, recording_rest_loopback};
use tokio::sync::mpsc::UnboundedReceiver;

const REJECTION: &str = r#"{"errorMessage":"rejected by fixture"}"#;

/// What became of one call to a server that rejects everything it receives.
#[derive(Debug, PartialEq)]
enum Outcome {
    /// The request reached the server.
    Sent,
    /// The client refused this identifier.
    Refused(String),
}

impl Outcome {
    fn of<T, R>(result: Result<ApiResponse<T>, OperationError<R>>) -> Self {
        match result {
            Err(OperationError::Rejected { status: 400, .. }) => Self::Sent,
            Err(OperationError::Client(error)) => Self::of_error(&error),
            _ => panic!("the fixture rejects every request readably with HTTP 400"),
        }
    }

    fn of_error(error: &Error) -> Self {
        match error {
            Error::Provider { status: 400, .. } => Self::Sent,
            Error::InvalidIdentifier(refused) => {
                assert_eq!(refused.kind(), InvalidIdKind::DotSegment);
                Self::Refused(refused.value().to_owned())
            }
            other => panic!("unexpected client error: {other:?}"),
        }
    }
}

struct Ids {
    account: AccountID,
    order: OrderSpecifier,
    trade: TradeSpecifier,
    transaction: TransactionID,
    instrument: InstrumentName,
}

fn ids(account: &str, order: &str, trade: &str, transaction: &str, instrument: &str) -> Ids {
    Ids {
        account: AccountID::new(account).expect("account"),
        order: OrderSpecifier::new(order).expect("order"),
        trade: TradeSpecifier::new(trade).expect("trade"),
        transaction: TransactionID::new(transaction).expect("transaction"),
        instrument: InstrumentName::new(instrument).expect("instrument"),
    }
}

fn fixture<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("valid fixture")
}

fn sent(requests: &mut UnboundedReceiver<String>) -> Vec<String> {
    std::iter::from_fn(|| requests.try_recv().ok()).collect()
}

/// Call every operation whose path names an identifier, in the order of the coverage ledger.
#[allow(
    clippy::too_many_lines,
    reason = "one call per operation keeps the path inventory reviewable"
)]
async fn call_every_operation(client: &Client, ids: &Ids) -> Vec<(&'static str, Outcome)> {
    let Ids {
        account,
        order,
        trade,
        transaction,
        instrument,
    } = ids;
    let market = json!({"order":{"type":"MARKET","instrument":"EUR_USD","units":"1","timeInForce":"FOK","positionFill":"DEFAULT"}});
    let extensions = json!({"clientExtensions":{"id":".."}});
    let mut outcomes = Vec::new();
    macro_rules! call {
        ($operation:ident($($argument:expr),*)) => {
            outcomes.push((
                stringify!($operation),
                Outcome::of(client.$operation(account, $($argument),*).await),
            ))
        };
    }
    macro_rules! open {
        ($operation:ident($($argument:expr),*)) => {
            outcomes.push((
                stringify!($operation),
                match client.$operation(account, $($argument),*).await {
                    Err(error) => Outcome::of_error(&error),
                    Ok(_) => panic!("the fixture rejects every stream"),
                },
            ))
        };
    }
    call!(account_details());
    call!(account_summary());
    call!(account_instruments(None));
    call!(configure_account(&fixture(json!({"alias":"fixture"}))));
    call!(account_changes(None));
    call!(create_order(&fixture(market.clone())));
    call!(list_orders(None));
    call!(list_pending_orders());
    call!(order_details(order));
    call!(replace_order(order, &fixture(market), None));
    call!(cancel_order(order, None));
    call!(update_order_client_extensions(
        order,
        &fixture(extensions.clone())
    ));
    call!(list_trades(None));
    call!(list_open_trades());
    call!(trade_details(trade));
    call!(close_trade(trade, &fixture(json!({"units":"ALL"}))));
    call!(update_trade_client_extensions(trade, &fixture(extensions)));
    call!(set_trade_dependent_orders(
        trade,
        &fixture(json!({"takeProfit":null}))
    ));
    call!(list_positions());
    call!(list_open_positions());
    call!(position_details(instrument));
    call!(close_position(
        instrument,
        &fixture(json!({"longUnits":"ALL"}))
    ));
    call!(list_transactions(None));
    call!(transaction_details(transaction));
    call!(transactions_by_id_range(&fixture(
        json!({"from":"1","to":"2"})
    )));
    call!(transactions_since_id(&fixture(json!({"id":"1"}))));
    call!(latest_candles(&fixture(
        json!({"candleSpecifications":["EUR_USD:M5:B"]})
    )));
    call!(pricing(&fixture(json!({"instruments":["EUR_USD"]}))));
    call!(instrument_candles(instrument, None));
    open!(stream_pricing(&fixture(json!({"instruments":["EUR_USD"]}))));
    open!(stream_transactions());
    outcomes
}

#[tokio::test]
async fn every_operation_sends_unusual_identifiers_as_one_encoded_segment() {
    let (url, mut requests, _server) = recording_rest_loopback("400 Bad Request", REJECTION).await;
    let client = fixture_client(url);
    let ids = ids("A 1/é", "@my.id", "@a/../b", "%2e%2e", r"EUR\USD?#");

    let outcomes = call_every_operation(&client, &ids).await;

    assert!(
        outcomes
            .iter()
            .all(|(_, outcome)| *outcome == Outcome::Sent)
    );
    let lines = [
        "GET /v3/accounts/A%201%2F%C3%A9 HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/summary HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/instruments HTTP/1.1",
        "PATCH /v3/accounts/A%201%2F%C3%A9/configuration HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/changes HTTP/1.1",
        "POST /v3/accounts/A%201%2F%C3%A9/orders HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/orders HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/pendingOrders HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/orders/%40my.id HTTP/1.1",
        "PUT /v3/accounts/A%201%2F%C3%A9/orders/%40my.id HTTP/1.1",
        "PUT /v3/accounts/A%201%2F%C3%A9/orders/%40my.id/cancel HTTP/1.1",
        "PUT /v3/accounts/A%201%2F%C3%A9/orders/%40my.id/clientExtensions HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/trades HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/openTrades HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/trades/%40a%2F..%2Fb HTTP/1.1",
        "PUT /v3/accounts/A%201%2F%C3%A9/trades/%40a%2F..%2Fb/close HTTP/1.1",
        "PUT /v3/accounts/A%201%2F%C3%A9/trades/%40a%2F..%2Fb/clientExtensions HTTP/1.1",
        "PUT /v3/accounts/A%201%2F%C3%A9/trades/%40a%2F..%2Fb/orders HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/positions HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/openPositions HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/positions/EUR%5CUSD%3F%23 HTTP/1.1",
        "PUT /v3/accounts/A%201%2F%C3%A9/positions/EUR%5CUSD%3F%23/close HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/transactions HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/transactions/%252e%252e HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/transactions/idrange?from=1&to=2 HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/transactions/sinceid?id=1 HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/candles/latest?candleSpecifications=EUR_USD%3AM5%3AB HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/pricing?instruments=EUR_USD HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/instruments/EUR%5CUSD%3F%23/candles HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/pricing/stream?instruments=EUR_USD HTTP/1.1",
        "GET /v3/accounts/A%201%2F%C3%A9/transactions/stream HTTP/1.1",
    ];
    assert_eq!(sent(&mut requests), lines);
}

#[tokio::test]
async fn every_operation_refuses_a_dot_segment_without_sending_a_request() {
    let order: &[&str] = &[
        "order_details",
        "replace_order",
        "cancel_order",
        "update_order_client_extensions",
    ];
    let trade: &[&str] = &[
        "trade_details",
        "close_trade",
        "update_trade_client_extensions",
        "set_trade_dependent_orders",
    ];
    let instrument: &[&str] = &["position_details", "close_position", "instrument_candles"];
    for dots in [".", ".."] {
        for (ids, refusing) in [
            (ids(dots, "1", "2", "3", "EUR_USD"), None),
            (ids("A", dots, "2", "3", "EUR_USD"), Some(order)),
            (ids("A", "1", dots, "3", "EUR_USD"), Some(trade)),
            (
                ids("A", "1", "2", dots, "EUR_USD"),
                Some(&["transaction_details"][..]),
            ),
            (ids("A", "1", "2", "3", dots), Some(instrument)),
        ] {
            let (url, mut requests, _server) =
                recording_rest_loopback("400 Bad Request", REJECTION).await;
            let client = fixture_client(url);

            let outcomes = call_every_operation(&client, &ids).await;

            assert_eq!(outcomes.len(), 31);
            let mut accepted = 0;
            for (operation, outcome) in outcomes {
                if refusing.is_none_or(|names| names.contains(&operation)) {
                    assert_eq!(outcome, Outcome::Refused(dots.to_owned()), "{operation}");
                } else {
                    assert_eq!(outcome, Outcome::Sent, "{operation}");
                    accepted += 1;
                }
            }
            let lines = sent(&mut requests);
            assert_eq!(lines.len(), accepted, "{lines:?}");
        }
    }
}

#[tokio::test]
async fn refused_exits_leave_the_request_budget_and_the_account_untouched() {
    let (url, mut requests, _server) = recording_rest_loopback("400 Bad Request", REJECTION).await;
    let client = fixture_client(url);
    let account = AccountID::new("A").expect("account");
    let dots = OrderSpecifier::new("..").expect("order specifier");
    let order = OrderSpecifier::new("1").expect("order specifier");

    // One more refusal than the whole local budget of 120 requests per second.
    for _ in 0..121 {
        let refused = client.cancel_order(&account, &dots, None).await;
        assert_eq!(Outcome::of(refused), Outcome::Refused("..".to_owned()));
    }
    let accepted = client.cancel_order(&account, &order, None).await;

    assert_eq!(Outcome::of(accepted), Outcome::Sent);
    assert_eq!(
        sent(&mut requests),
        ["PUT /v3/accounts/A/orders/1/cancel HTTP/1.1"]
    );
}

#[tokio::test]
async fn unusual_order_specifiers_keep_their_exact_path() {
    for (specifier, encoded) in [
        ("6543", "6543"),
        ("...", "..."),
        (".a", ".a"),
        ("a.", "a."),
        ("..a", "..a"),
        ("@.", "%40."),
        ("@..", "%40.."),
        ("@my-order_1~x", "%40my-order_1~x"),
        ("%2e", "%252e"),
        (".%2E", ".%252E"),
        ("%2E%2e", "%252E%252e"),
        ("/", "%2F"),
        ("../..", "..%2F.."),
        (r"..\..", "..%5C.."),
        ("..?", "..%3F"),
        ("..#", "..%23"),
        (" ", "%20"),
        (" .. ", "%20..%20"),
        ("..\u{a0}", "..%C2%A0"),
        ("\u{ff0e}\u{ff0e}", "%EF%BC%8E%EF%BC%8E"),
    ] {
        let (url, mut requests, _server) =
            recording_rest_loopback("400 Bad Request", REJECTION).await;
        let order = OrderSpecifier::new(specifier).expect("order specifier");
        let account = AccountID::new("A").expect("account");

        let result = fixture_client(url)
            .cancel_order(&account, &order, None)
            .await;

        assert_eq!(Outcome::of(result), Outcome::Sent, "{specifier:?}");
        assert_eq!(
            sent(&mut requests),
            [format!(
                "PUT /v3/accounts/A/orders/{encoded}/cancel HTTP/1.1"
            )],
            "{specifier:?}"
        );
    }
}

#[test]
fn empty_and_control_character_identifiers_are_still_refused_at_construction() {
    for (value, kind) in [
        ("", InvalidIdKind::Empty),
        ("..\t", InvalidIdKind::ControlCharacter),
        (".\n.", InvalidIdKind::ControlCharacter),
        ("\0", InvalidIdKind::ControlCharacter),
        ("..\u{7f}", InvalidIdKind::ControlCharacter),
        ("..\u{85}", InvalidIdKind::ControlCharacter),
    ] {
        assert_eq!(
            OrderSpecifier::new(value).expect_err("invalid").kind(),
            kind
        );
        assert!(serde_json::from_value::<OrderSpecifier>(json!(value)).is_err());
    }
}

#[tokio::test]
async fn a_reply_naming_a_dot_segment_decodes_but_the_identifier_cannot_become_a_path() {
    let (url, mut requests, _server) =
        recording_rest_loopback("200 OK", r#"{"accounts":[{"id":".."}]}"#).await;
    let client = fixture_client(url);

    let accounts = client.list_accounts().await.expect("decoded reply").body;
    let account = accounts.accounts.expect("accounts")[0]
        .id
        .clone()
        .expect("account identifier");

    assert_eq!(account.as_str(), "..");
    assert!(matches!(
        client.account_details(&account).await,
        Err(OperationError::Client(Error::InvalidIdentifier(refused)))
            if refused.value() == ".." && refused.kind() == InvalidIdKind::DotSegment
    ));
    assert_eq!(sent(&mut requests), ["GET /v3/accounts HTTP/1.1"]);
}

#[tokio::test]
async fn a_mutation_reply_naming_a_dot_segment_keeps_its_evidence_and_does_not_fence() {
    let (url, _requests, _server) = recording_rest_loopback(
        "200 OK",
        r#"{"relatedTransactionIDs":[".","7"],"lastTransactionID":".."}"#,
    )
    .await;
    let client = fixture_client(url);
    let account = AccountID::new("A").expect("account");
    let order = OrderSpecifier::new("1").expect("order");

    for _ in 0..2 {
        let reply = client
            .cancel_order(&account, &order, None)
            .await
            .expect("decoded reply")
            .body;
        let related: Vec<_> = reply
            .related_transaction_ids
            .iter()
            .flatten()
            .map(TransactionID::as_str)
            .collect();
        assert_eq!(related, [".", "7"]);
        assert_eq!(
            reply
                .last_transaction_id
                .as_ref()
                .map(TransactionID::as_str),
            Some("..")
        );
    }
}

#[tokio::test]
async fn transaction_details_refuses_only_exact_reserved_route_names() {
    let (url, mut requests, _server) = recording_rest_loopback("400 Bad Request", REJECTION).await;
    let client = fixture_client(url);
    let account = AccountID::new("A").expect("account");

    for name in ["idrange", "sinceid", "stream"] {
        let id = TransactionID::new(name).expect("transaction");
        let result = client.transaction_details(&account, &id).await;
        assert!(matches!(
            result, Err(OperationError::Client(Error::InvalidIdentifier(refused)))
                if refused.value() == name && refused.kind() == InvalidIdKind::ReservedTransactionRoute
        ));
    }

    for name in ["00042", "stream1"] {
        let id = TransactionID::new(name).expect("transaction");
        assert_eq!(
            Outcome::of(client.transaction_details(&account, &id).await),
            Outcome::Sent
        );
    }
    assert_eq!(
        sent(&mut requests),
        [
            "GET /v3/accounts/A/transactions/00042 HTTP/1.1",
            "GET /v3/accounts/A/transactions/stream1 HTTP/1.1",
        ]
    );
}
