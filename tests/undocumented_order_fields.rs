// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Decodes the order fields OANDA sends without defining them, and keeps them out of requests.
//!
//! The rows are synthetic, in the shape of recorded Practice order reads and transactions.
//! Market-if-touched orders, their transactions and the three entry rejects are from 2026-10-12 on
//! one hedging account; exits and the closed trade on a cancelled exit are from 2026-12-22 on a
//! netting and a hedging account; limit and stop orders are from both.
// Assertions and fixture setup intentionally fail fast in tests; production paths return errors.
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "test setup and assertions fail immediately with fixture context"
)]

use oanda_client::models::{
    Order, OrderCancelTransaction, OrderPartialFill, OrderTriggerMode, StopLossOrder, Transaction,
};
use oanda_client::order::CreateOrderBody;
use oanda_client::trade::SetTradeDependentOrdersBody;
use oanda_client::{
    AccountID, Error, OperationError, Patch, TradeID, TradeSpecifier, TransactionID,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::net::TcpListener;

mod support;
use support::fixture_client;

/// Each row decodes and re-encodes unchanged with `fields`, with an unknown value of each, and
/// without them.
fn keeps<T: Serialize + DeserializeOwned>(row: &Value, fields: &[&str]) {
    let same = |wire: Value| {
        let decoded: T = serde_json::from_value(wire.clone()).expect("decode the row");
        assert_eq!(serde_json::to_value(decoded).expect("encode the row"), wire);
    };
    same(row.clone());
    for field in fields {
        assert!(row.get(field).is_some(), "the row states {field}");
        let mut unknown = row.clone();
        unknown[field] = json!("SOMETHING_NEW");
        same(unknown);
        let mut absent = row.clone();
        absent.as_object_mut().expect("object").remove(*field);
        same(absent);
    }
}

fn entry(kind: &str) -> Value {
    json!({"id": "7", "type": kind, "instrument": "EUR_USD", "units": "1", "price": "1.1",
        "timeInForce": "GTC", "positionFill": "DEFAULT", "triggerCondition": "DEFAULT",
        "partialFill": "DEFAULT_FILL"})
}

fn exit(kind: &str, terms: (&str, &str)) -> Value {
    let mut row = json!({"id": "8", "type": kind, "tradeID": "6", "timeInForce": "GTC",
        "triggerCondition": "DEFAULT", "triggerMode": "TOP_OF_BOOK"});
    row[terms.0] = json!(terms.1);
    row
}

#[test]
fn an_order_read_keeps_its_trigger_mode_and_partial_fill() {
    keeps::<Order>(&entry("LIMIT"), &["partialFill"]);
    keeps::<Order>(&entry("MARKET_IF_TOUCHED"), &["partialFill"]);
    let mut stop = entry("STOP");
    stop["triggerMode"] = json!("TOP_OF_BOOK");
    keeps::<Order>(&stop, &["partialFill", "triggerMode"]);
    keeps::<Order>(&exit("STOP_LOSS", ("price", "1.1")), &["triggerMode"]);
    keeps::<Order>(
        &exit("TRAILING_STOP_LOSS", ("distance", "0.01")),
        &["triggerMode"],
    );
}

#[test]
fn a_transaction_keeps_its_trigger_mode_and_partial_fill() {
    for kind in ["LIMIT_ORDER", "MARKET_IF_TOUCHED_ORDER"] {
        keeps::<Transaction>(&entry(kind), &["partialFill"]);
        keeps::<Transaction>(&entry(&format!("{kind}_REJECT")), &["partialFill"]);
    }
    for kind in ["STOP_ORDER", "STOP_ORDER_REJECT"] {
        let mut stop = entry(kind);
        stop["triggerMode"] = json!("TOP_OF_BOOK");
        keeps::<Transaction>(&stop, &["partialFill", "triggerMode"]);
    }
    keeps::<Transaction>(&exit("STOP_LOSS_ORDER", ("price", "1.1")), &["triggerMode"]);
    keeps::<Transaction>(
        &exit("TRAILING_STOP_LOSS_ORDER", ("distance", "0.01")),
        &["triggerMode"],
    );
}

#[test]
fn an_exit_on_fill_keeps_its_trigger_mode() {
    for field in ["stopLossOnFill", "trailingStopLossOnFill"] {
        for mode in [Some("TOP_OF_BOOK"), Some("SOMETHING_NEW"), None] {
            let mut row = entry("LIMIT");
            row[field] = json!({"distance": "0.01", "timeInForce": "GTC"});
            if let Some(mode) = mode {
                row[field]["triggerMode"] = json!(mode);
            }
            keeps::<Order>(&row, &["partialFill"]);
        }
    }
}

#[test]
fn an_unknown_trigger_mode_or_partial_fill_is_kept_as_unknown() {
    let mut row = exit("STOP_LOSS", ("price", "1.1"));
    let mode = |row: &Value| {
        serde_json::from_value::<StopLossOrder>(row.clone())
            .expect("decode the stop")
            .trigger_mode
    };
    assert_eq!(mode(&row), Some(OrderTriggerMode::TopOfBook));
    row["triggerMode"] = json!("SOMETHING_NEW");
    assert_eq!(
        mode(&row),
        Some(OrderTriggerMode::Unknown("SOMETHING_NEW".to_owned()))
    );
    row.as_object_mut().expect("object").remove("triggerMode");
    assert_eq!(mode(&row), None);

    let partial = |value: &str| serde_json::from_value::<OrderPartialFill>(json!(value)).unwrap();
    assert_eq!(partial("DEFAULT"), OrderPartialFill::Default);
    assert_eq!(partial("DEFAULT_FILL"), OrderPartialFill::DefaultFill);
    assert_eq!(
        partial("OTHER"),
        OrderPartialFill::Unknown("OTHER".to_owned())
    );
}

#[test]
fn a_cancelled_exit_names_the_trade_that_closed_and_its_closing_transaction() {
    let row = json!({"id": "9", "type": "ORDER_CANCEL", "orderID": "8",
        "reason": "LINKED_TRADE_CLOSED", "closedTradeID": "6", "tradeCloseTransactionID": "10"});
    keeps::<Transaction>(&row, &["closedTradeID", "tradeCloseTransactionID"]);
    let cancel: OrderCancelTransaction = serde_json::from_value(row).expect("decode the cancel");
    assert_eq!(cancel.closed_trade_id, Some(TradeID::new("6").unwrap()));
    assert_eq!(
        cancel.trade_close_transaction_id,
        Some(TransactionID::new("10").unwrap())
    );
}

/// Asserts that stop details stating a trigger mode, known or not, never reach the network.
async fn refused_before_send(body: impl Fn(&str) -> SetTradeDependentOrdersBody) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("loopback bind");
    let address = listener.local_addr().expect("address");
    let client = fixture_client(format!("http://{address}/").parse().expect("URL"));
    let account = AccountID::new("101-001-1234567-001").expect("account");
    let trade = TradeSpecifier::new("6").expect("trade");
    for mode in ["TOP_OF_BOOK", "SOMETHING_NEW"] {
        let sent = client
            .set_trade_dependent_orders(&account, &trade, &body(mode))
            .await;
        let Err(OperationError::Client(Error::InvalidInput(reason))) = sent else {
            panic!("{mode} was not refused: {sent:?}");
        };
        assert!(reason.contains("clear trigger_mode"), "{reason}");
    }
    assert!(
        futures_util::poll!(Box::pin(listener.accept())).is_pending(),
        "a refused request was sent"
    );
}

const UNCHANGED: SetTradeDependentOrdersBody = SetTradeDependentOrdersBody {
    take_profit: Patch::Unchanged,
    stop_loss: Patch::Unchanged,
    trailing_stop_loss: Patch::Unchanged,
    guaranteed_stop_loss: Patch::Unchanged,
};

#[tokio::test]
async fn stop_loss_details_that_state_a_trigger_mode_are_refused_before_sending() {
    refused_before_send(|mode| SetTradeDependentOrdersBody {
        stop_loss: Patch::Set(
            serde_json::from_value(json!({"price": "1.1", "triggerMode": mode})).expect("details"),
        ),
        ..UNCHANGED
    })
    .await;
}

#[tokio::test]
async fn trailing_stop_details_that_state_a_trigger_mode_are_refused_before_sending() {
    refused_before_send(|mode| SetTradeDependentOrdersBody {
        trailing_stop_loss: Patch::Set(
            serde_json::from_value(json!({"distance": "0.01", "triggerMode": mode}))
                .expect("details"),
        ),
        ..UNCHANGED
    })
    .await;
}

#[tokio::test]
async fn an_entry_whose_exit_on_fill_states_a_trigger_mode_is_refused_before_sending() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("loopback bind");
    let address = listener.local_addr().expect("address");
    let client = fixture_client(format!("http://{address}/").parse().expect("URL"));
    let account = AccountID::new("101-001-1234567-001").expect("account");
    for (kind, price, duration) in [
        ("MARKET", None, "FOK"),
        ("LIMIT", Some("1.2"), "GTC"),
        ("STOP", Some("1.2"), "GTC"),
        ("MARKET_IF_TOUCHED", Some("1.2"), "GTC"),
    ] {
        for (exit, details) in [
            (
                "stopLossOnFill",
                json!({"price": "1.1", "triggerMode": "TOP_OF_BOOK"}),
            ),
            (
                "trailingStopLossOnFill",
                json!({"distance": "0.01", "triggerMode": "TOP_OF_BOOK"}),
            ),
        ] {
            let mut order = json!({
                "type": kind,
                "instrument": "EUR_USD",
                "units": "1",
                "timeInForce": duration,
                "positionFill": "DEFAULT",
            });
            if let Some(price) = price {
                order["price"] = json!(price);
                order["triggerCondition"] = json!("DEFAULT");
            }
            order[exit] = details;
            let body: CreateOrderBody =
                serde_json::from_value(json!({ "order": order })).expect("body");
            let sent = client.create_order(&account, &body).await;
            let Err(OperationError::Client(Error::InvalidInput(reason))) = sent else {
                panic!("{kind} with {exit} was not refused: {sent:?}");
            };
            assert!(reason.contains("clear trigger_mode"), "{reason}");
        }
    }
    assert!(
        futures_util::poll!(Box::pin(listener.accept())).is_pending(),
        "a refused request was sent"
    );
}
