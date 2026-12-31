// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Synthetic daily financing and dividend adjustments with Practice conversion fields.

use oanda_client::models::Transaction;
use serde_json::{Value, json};

fn round_trip(wire: &Value) -> serde_json::Result<()> {
    let decoded: Transaction = serde_json::from_value(wire.clone())?;
    assert_eq!(serde_json::to_value(decoded)?, *wire);
    Ok(())
}

#[test]
fn financing_keeps_distinct_costs_for_the_account_position_and_trade() -> serde_json::Result<()> {
    round_trip(&json!({
        "type": "DAILY_FINANCING",
        "homeConversionCost": "-0.0000000000000000000000000001",
        "baseHomeConversionCost": "0.0000",
        "positionFinancings": [{
            "instrument": "EUR_GBP",
            "homeConversionCost": "0.0230",
            "baseHomeConversionCost": "-0.0310",
            "homeConversionFactors": {
                "gainQuoteHome": {"factor": "1.2500"},
                "lossQuoteHome": {"factor": "1.2700"}
            },
            "openTradeFinancings": [{
                "tradeID": "7",
                "homeConversionCost": "0",
                "baseHomeConversionCost": "0.1000000000000000000000000001"
            }, {"tradeID": "8"}]
        }, {"instrument": "GBP_USD"}]
    }))?;
    round_trip(&json!({"type": "DAILY_FINANCING", "financing": "1.2000"}))
}

#[test]
fn dividend_adjustments_keep_transaction_and_trade_costs() -> serde_json::Result<()> {
    round_trip(&json!({
        "type": "DIVIDEND_ADJUSTMENT",
        "homeConversionCost": "0.0000",
        "homeConversionFactors": {
            "gainBaseHome": {"factor": "1.0100"},
            "lossBaseHome": {"factor": "1.0200"}
        },
        "openTradeDividendAdjustments": [
            {"tradeID": "7", "homeConversionCost": "-0.1234567890123456789012345678"},
            {"tradeID": "8"}
        ]
    }))?;
    round_trip(&json!({"type": "DIVIDEND_ADJUSTMENT", "dividendAdjustment": "1.2000"}))
}

#[test]
fn an_unrepresentable_conversion_cost_refuses_the_transaction() {
    let cost = "0.00000000000000000000000000001";
    for wire in [
        json!({"type": "DAILY_FINANCING", "baseHomeConversionCost": cost}),
        json!({"type": "DAILY_FINANCING", "positionFinancings": [{"homeConversionCost": cost}]}),
        json!({"type": "DAILY_FINANCING", "positionFinancings": [{
            "openTradeFinancings": [{"baseHomeConversionCost": cost}]
        }]}),
        json!({"type": "DIVIDEND_ADJUSTMENT", "homeConversionCost": cost}),
        json!({"type": "DIVIDEND_ADJUSTMENT", "openTradeDividendAdjustments": [
            {"homeConversionCost": cost}
        ]}),
    ] {
        assert!(serde_json::from_value::<Transaction>(wire).is_err());
    }
}
