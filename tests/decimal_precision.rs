// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Wire financial tokens are never rounded or reinterpreted during decoding.
// Assertions and fixture setup intentionally fail fast in tests; production paths return errors.
#![allow(
    clippy::expect_used,
    reason = "test setup and assertions fail immediately with fixture context"
)]

use oanda_client::models::{CandlestickData, Instrument, MarketOrderRequest, PriceBucket};
use oanda_client::order::CreateOrderBody;
use oanda_client::pricing::PricingQuery;
use oanda_client::{
    AccountID, Error, InstrumentName, OperationError, PositionCloseoutUnits, TradeCloseoutUnits,
};
use serde_json::{Value, json};

mod support;
use support::{fixture_client, http, server};

const ORDER_FILL: &str = include_str!("fixtures/open-fill/order-fill.json");

/// Text that is not a plain decimal number.
const MALFORMED: [&str; 33] = [
    "",
    " ",
    "+",
    "-",
    ".",
    "-.",
    "e3",
    ".e3",
    "1e",
    "1e+",
    "1e-",
    "1_2",
    "1_",
    "_1",
    "1_.5",
    "1._5",
    "1.2_5",
    "1_2e3",
    "1e1_0",
    "79228162514_264337593543950335",
    "1e-+2",
    "1e+-2",
    "1e++2",
    "1e--2",
    "--1",
    "+-1",
    " 1",
    "1 ",
    "1,000",
    "1.2.3",
    "1e2.5",
    "NaN",
    "0x10",
];

/// Plain decimal text with the exact value and scale it decodes to.
const PLAIN: [(&str, &str); 20] = [
    ("12", "12"),
    ("+12", "12"),
    ("-12", "-12"),
    ("007", "7"),
    ("1.2300", "1.2300"),
    ("5.", "5"),
    (".5", "0.5"),
    ("-.5", "-0.5"),
    ("1e3", "1000"),
    ("1E3", "1000"),
    ("1e+3", "1000"),
    ("-1.5e-2", "-0.015"),
    ("1e-02", "0.01"),
    ("1.2300e-1", "0.12300"),
    ("1.50e1", "15.0"),
    ("5.e1", "50"),
    (".5e1", "5"),
    ("0e0", "0"),
    ("1e-28", "0.0000000000000000000000000001"),
    (
        "79228162514264337593543950335",
        "79228162514264337593543950335",
    ),
];

fn bucket_price(text: &str) -> serde_json::Result<Option<String>> {
    serde_json::from_value::<PriceBucket>(json!({ "price": text }))
        .map(|bucket| bucket.price.map(|price| price.to_string()))
}

fn market_order(units: &str) -> Value {
    json!({
        "type": "MARKET",
        "instrument": "EUR_USD",
        "units": units,
        "timeInForce": "FOK",
        "positionFill": "DEFAULT",
    })
}

fn required_units(text: &str) -> serde_json::Result<String> {
    serde_json::from_value::<MarketOrderRequest>(market_order(text))
        .map(|order| order.units.to_string())
}

fn trade_closeout(text: &str) -> serde_json::Result<TradeCloseoutUnits> {
    serde_json::from_value(json!(text))
}

fn position_closeout(text: &str) -> serde_json::Result<PositionCloseoutUnits> {
    serde_json::from_value(json!(text))
}

/// Fails with every malformed spelling `decode` accepted and the value it produced.
fn assert_refuses_malformed<T: std::fmt::Debug>(decode: impl Fn(&str) -> serde_json::Result<T>) {
    let accepted: Vec<_> = MALFORMED
        .into_iter()
        .filter_map(|text| Some((text, decode(text).ok()?)))
        .collect();
    assert!(accepted.is_empty(), "accepted {accepted:?}");
}

#[test]
fn malformed_text_is_refused_by_an_optional_price() {
    assert_refuses_malformed(bucket_price);
}

#[test]
fn malformed_text_is_refused_by_required_units() {
    assert_refuses_malformed(required_units);
}

#[test]
fn malformed_text_is_refused_by_closeout_units() {
    assert_refuses_malformed(trade_closeout);
    assert_refuses_malformed(position_closeout);
}

#[test]
fn plain_decimal_text_keeps_its_exact_value_and_scale() {
    for (text, exact) in PLAIN {
        let price = bucket_price(text).expect(text);
        assert_eq!(price.as_deref(), Some(exact), "price {text}");
        assert_eq!(required_units(text).expect(text), exact, "units {text}");
    }
}

#[test]
fn closeout_units_read_the_same_plain_decimal_text() {
    for (text, exact) in PLAIN {
        let exact = json!(exact);
        let trade = trade_closeout(text).expect(text);
        assert_eq!(serde_json::to_value(trade).expect(text), exact, "{text}");
        let position = position_closeout(text).expect(text);
        assert_eq!(serde_json::to_value(position).expect(text), exact, "{text}");
    }
}

#[tokio::test]
async fn a_malformed_price_is_a_decode_error_on_a_read() {
    let body = r#"{"prices":[{"type":"PRICE","instrument":"EUR_USD","closeoutBid":"1_2"}]}"#;
    let (url, task) = server(http("200 OK", "application/json", body)).await;
    let query = PricingQuery {
        instruments: vec![InstrumentName::new("EUR_USD").expect("instrument")],
        since: None,
        include_units_available: None,
        include_home_conversions: None,
    };
    let outcome = fixture_client(url)
        .pricing(&AccountID::new("101-001-1-001").expect("account"), &query)
        .await;
    assert!(
        matches!(outcome, Err(OperationError::Client(Error::Decode(_)))),
        "{outcome:?}"
    );
    task.await.expect("server");
}

#[tokio::test]
async fn malformed_fill_units_leave_the_order_ambiguous_and_fence_the_account() {
    let mut fill: Value = serde_json::from_str(ORDER_FILL).expect("fixture parses");
    fill["transaction"]["units"] = json!("1_000");
    let body = json!({ "orderFillTransaction": fill["transaction"] }).to_string();
    let (url, task) = server(http("201 Created", "application/json", &body)).await;
    let client = fixture_client(url);
    let account = AccountID::new("101-001-1-001").expect("account");
    let order: CreateOrderBody =
        serde_json::from_value(json!({ "order": market_order("1000") })).expect("order");

    let first = client.create_order(&account, &order).await;
    assert!(
        matches!(
            first,
            Err(OperationError::Client(Error::AmbiguousMutation {
                status: Some(201),
                ..
            }))
        ),
        "{first:?}"
    );
    let second = client.create_order(&account, &order).await;
    assert!(
        matches!(
            second,
            Err(OperationError::Client(Error::ReconciliationRequired { .. }))
        ),
        "{second:?}"
    );
    task.await.expect("server");
}

#[test]
fn nonrepresentable_financial_tokens_are_refused() {
    for token in [
        "0.12345678901234567890123456789",
        "0.00000000000000000000000000001",
        "79228162514264337593543950336",
        "0.12345678901234567890123456789e1",
        "1e-29",
        "1e29",
    ] {
        for key in ["price", "liquidity"] {
            let json = format!(r#"{{"{key}":"{token}"}}"#);
            assert!(serde_json::from_str::<PriceBucket>(&json).is_err());
        }
        assert!(serde_json::from_str::<CandlestickData>(&format!(r#"{{"o":"{token}"}}"#)).is_err());
        assert!(
            serde_json::from_str::<Instrument>(&format!(r#"{{"minimumTradeSize":"{token}"}}"#))
                .is_err()
        );
    }
}

#[test]
fn decimal_strings_and_numeric_liquidity_keep_their_exact_value() -> Result<(), serde_json::Error> {
    let value: PriceBucket =
        serde_json::from_str(r#"{"price":"-0.125","liquidity":0.0000000000000000000000000001}"#)?;
    assert_eq!(value.price, Some(rust_decimal::Decimal::new(-125, 3)));
    assert_eq!(value.liquidity, Some(rust_decimal::Decimal::new(1, 28)));
    let value: PriceBucket =
        serde_json::from_str(r#"{"price":"79228162514264337593543950335","liquidity":1e3}"#)?;
    assert_eq!(value.price, Some(rust_decimal::Decimal::MAX));
    assert_eq!(value.liquidity, Some(rust_decimal::Decimal::from(1000)));
    Ok(())
}
