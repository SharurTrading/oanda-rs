// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Amounts stay exact strings whatever `rust_decimal` features the build enables.
// Assertions and fixture setup intentionally fail fast in tests; production paths return errors.
#![allow(
    clippy::expect_used,
    reason = "test setup and assertions fail immediately with fixture context"
)]

use oanda_client::models::{
    ClientPrice, InstrumentCommission, Order, TakeProfitDetails, Transaction,
};
use oanda_client::pricing::{InstrumentCandlesQuery, LatestCandlesQuery};
use oanda_client::{
    AccountID, CandleSpecification, Client, InstrumentName, OrderSpecifier, PositionCloseoutUnits,
    TradeCloseoutUnits, TradeSpecifier,
};
use rust_decimal::Decimal;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

#[path = "../../support/mod.rs"]
mod support;
use support::{fixture_client, http, server};

/// 28 fractional digits: more than a float can hold.
const AMOUNT: &str = "0.1234567890123456789012345678";

/// Amounts with the digits, sign and scale a rounded or normalized writer would change.
const AMOUNTS: [&str; 8] = [
    AMOUNT,
    "-0.1234567890123456789012345678",
    "79228162514264337593543950335",
    "-79228162514264337593543950335",
    "0.0000000000000000000000000001",
    "1.2300",
    "100",
    "0.00",
];

const TIME: &str = "2024-01-02T03:04:05.123456789Z";

fn account() -> AccountID {
    AccountID::new("101-001-1-001").expect("account")
}

fn read<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("fixture decodes")
}

/// The request line and body one call sends.
async fn sent<F: Future>(call: impl FnOnce(Client) -> F) -> (String, String) {
    let (url, task) = server(http("200 OK", "application/json", "{}")).await;
    // Only the request is under test; the empty answer is not a valid response to every call.
    let _outcome = call(fixture_client(url)).await;
    let request = task.await.expect("server");
    let (head, body) = request.split_once("\r\n\r\n").expect("request head");
    let line = head.lines().next().expect("request line");
    (line.to_owned(), body.to_owned())
}

/// Decode `wire`, and require the same text back from every route to JSON.
fn assert_rewritten<T: Serialize + DeserializeOwned>(wire: &str) {
    let value: T = serde_json::from_str(wire).expect(wire);
    assert_eq!(serde_json::to_string(&value).expect(wire), wire);
    let tree = serde_json::to_value(&value).expect(wire);
    assert_eq!(tree.to_string(), wire);
}

#[test]
fn the_build_has_the_features_it_claims_to_test() {
    let amount: Decimal = AMOUNT.parse().expect("amount");
    let own = serde_json::to_string(&amount).expect("dependency writer");
    let exact = match (
        cfg!(feature = "serde-float"),
        cfg!(feature = "serde-arbitrary-precision"),
    ) {
        (false, _) => own == format!("\"{AMOUNT}\""),
        (true, true) => own == AMOUNT,
        (true, false) => own.starts_with("0.12345678901234") && own.len() < AMOUNT.len(),
    };
    assert!(exact, "rust_decimal wrote {own}");
}

#[tokio::test]
async fn a_new_order_sends_its_exact_amounts() {
    let body = read(json!({ "order": {
        "type": "MARKET", "instrument": "EUR_USD", "units": AMOUNT, "timeInForce": "FOK",
        "positionFill": "DEFAULT", "priceBound": "1.2300",
        "takeProfitOnFill": { "price": AMOUNT },
        "trailingStopLossOnFill": { "distance": "0.0500" },
    }}));
    let (line, body) =
        sent(async |client: Client| client.create_order(&account(), &body).await).await;
    assert_eq!(line, "POST /v3/accounts/101-001-1-001/orders HTTP/1.1");
    assert_eq!(
        body,
        concat!(
            r#"{"order":{"instrument":"EUR_USD","positionFill":"DEFAULT","priceBound":"1.2300","#,
            r#""takeProfitOnFill":{"price":"0.1234567890123456789012345678"},"timeInForce":"FOK","#,
            r#""trailingStopLossOnFill":{"distance":"0.0500"},"type":"MARKET","#,
            r#""units":"0.1234567890123456789012345678"}}"#,
        )
    );
}

#[tokio::test]
async fn a_replacement_order_sends_its_exact_amounts() {
    let body = read(json!({ "order": {
        "type": "LIMIT", "instrument": "EUR_USD", "units": "-100", "price": AMOUNT,
        "timeInForce": "GTC", "positionFill": "DEFAULT", "triggerCondition": "DEFAULT",
    }}));
    let order = OrderSpecifier::new("7").expect("order");
    let (line, body) =
        sent(async |client: Client| client.replace_order(&account(), &order, &body, None).await)
            .await;
    assert_eq!(line, "PUT /v3/accounts/101-001-1-001/orders/7 HTTP/1.1");
    assert_eq!(
        body,
        concat!(
            r#"{"order":{"instrument":"EUR_USD","positionFill":"DEFAULT","#,
            r#""price":"0.1234567890123456789012345678","timeInForce":"GTC","#,
            r#""triggerCondition":"DEFAULT","type":"LIMIT","units":"-100"}}"#,
        )
    );
}

#[tokio::test]
async fn dependent_orders_send_their_exact_amounts() {
    let body = read(json!({
        "takeProfit": { "price": AMOUNT }, "stopLoss": null,
        "trailingStopLoss": { "distance": "0.0500" },
    }));
    let trade = TradeSpecifier::new("7").expect("trade");
    let (line, body) = sent(async |client: Client| {
        client
            .set_trade_dependent_orders(&account(), &trade, &body)
            .await
    })
    .await;
    assert_eq!(
        line,
        "PUT /v3/accounts/101-001-1-001/trades/7/orders HTTP/1.1"
    );
    assert_eq!(
        body,
        concat!(
            r#"{"stopLoss":null,"takeProfit":{"price":"0.1234567890123456789012345678"},"#,
            r#""trailingStopLoss":{"distance":"0.0500"}}"#,
        )
    );
}

#[tokio::test]
async fn closeouts_send_their_exact_quantities() {
    let trade = TradeSpecifier::new("7").expect("trade");
    let body = read(json!({ "units": AMOUNT }));
    let (_, body) =
        sent(async |client: Client| client.close_trade(&account(), &trade, &body).await).await;
    assert_eq!(body, r#"{"units":"0.1234567890123456789012345678"}"#);

    let instrument = InstrumentName::new("EUR_USD").expect("instrument");
    let body = read(json!({ "longUnits": AMOUNT, "shortUnits": "NONE" }));
    let (_, body) =
        sent(async |client: Client| client.close_position(&account(), &instrument, &body).await)
            .await;
    assert_eq!(
        body,
        r#"{"longUnits":"0.1234567890123456789012345678","shortUnits":"NONE"}"#
    );
}

#[tokio::test]
async fn an_account_change_sends_its_exact_margin_rate() {
    let body = read(json!({ "marginRate": AMOUNT }));
    let (line, body) =
        sent(async |client: Client| client.configure_account(&account(), &body).await).await;
    assert_eq!(
        line,
        "PATCH /v3/accounts/101-001-1-001/configuration HTTP/1.1"
    );
    assert_eq!(body, r#"{"marginRate":"0.1234567890123456789012345678"}"#);
}

#[tokio::test]
async fn queries_send_their_exact_units() {
    let latest = LatestCandlesQuery {
        candle_specifications: vec![CandleSpecification::new("EUR_USD:S5:M").expect("candles")],
        units: Some(AMOUNT.parse().expect("amount")),
        smooth: None,
        daily_alignment: None,
        alignment_timezone: None,
        weekly_alignment: None,
    };
    let (line, _) =
        sent(async |client: Client| client.latest_candles(&account(), &latest).await).await;
    assert_eq!(
        line,
        "GET /v3/accounts/101-001-1-001/candles/latest?candleSpecifications=EUR_USD%3AS5%3AM\
         &units=0.1234567890123456789012345678 HTTP/1.1"
    );

    let instrument = InstrumentName::new("EUR_USD").expect("instrument");
    let candles = InstrumentCandlesQuery {
        units: Some("1.2300".parse().expect("amount")),
        ..InstrumentCandlesQuery::default()
    };
    let (line, _) = sent(async |client: Client| {
        client
            .instrument_candles(&account(), &instrument, Some(&candles))
            .await
    })
    .await;
    assert_eq!(
        line,
        "GET /v3/accounts/101-001-1-001/instruments/EUR_USD/candles?units=1.2300 HTTP/1.1"
    );
}

#[test]
fn every_kind_of_amount_keeps_its_value_and_scale() {
    for amount in AMOUNTS {
        // Optional and required fields, then the same inside lists and tagged unions.
        assert_rewritten::<InstrumentCommission>(&format!(r#"{{"commission":"{amount}"}}"#));
        assert_rewritten::<TakeProfitDetails>(&format!(r#"{{"price":"{amount}"}}"#));
        assert_rewritten::<ClientPrice>(&format!(
            r#"{{"bids":[{{"price":"{amount}"}},{{"price":"{amount}"}}]}}"#
        ));
        assert_rewritten::<Order>(&format!(
            r#"{{"createTime":"{TIME}","distance":"{amount}","id":"1","state":"PENDING","timeInForce":"GTC","tradeID":"1","triggerCondition":"DEFAULT","type":"TRAILING_STOP_LOSS"}}"#
        ));
        assert_rewritten::<Transaction>(&format!(
            r#"{{"accountBalance":"{amount}","amount":"{amount}","type":"TRANSFER_FUNDS"}}"#
        ));
        assert_rewritten::<TradeCloseoutUnits>(&format!(r#""{amount}""#));
        assert_rewritten::<PositionCloseoutUnits>(&format!(r#""{amount}""#));
    }
}

#[test]
fn provider_numbers_are_read_exactly_and_written_as_strings() {
    for amount in AMOUNTS {
        let price: ClientPrice =
            serde_json::from_str(&format!(r#"{{"bids":[{{"liquidity":{amount}}}]}}"#))
                .expect(amount);
        assert_eq!(
            serde_json::to_string(&price).expect(amount),
            format!(r#"{{"bids":[{{"liquidity":"{amount}"}}]}}"#)
        );
    }
}
