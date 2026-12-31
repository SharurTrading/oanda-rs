// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Synthetic pricing stream records with home currency conversion factors.

use oanda_client::{
    AccountID, Error, HttpStream, InstrumentName, PriceStreamEvent, pricing::StreamPricingQuery,
};
use rust_decimal::Decimal;
use serde_json::json;
use support::{fixture_client, http, server};

mod support;

async fn pricing_stream(
    records: &str,
) -> Result<HttpStream<PriceStreamEvent>, Box<dyn std::error::Error>> {
    let (url, task) = server(http("200 OK", "application/octet-stream", records)).await;
    let client = fixture_client(url);
    let query = StreamPricingQuery {
        instruments: vec![InstrumentName::new("EUR_USD")?],
        snapshot: Some(true),
        include_home_conversions: Some(true),
    };
    let stream = client
        .stream_pricing(&AccountID::new("101-001-1-001")?, &query)
        .await?;
    let request = task.await?;
    assert!(request.contains("snapshot=true"));
    assert!(request.contains("includeHomeConversions=true"));
    Ok(stream)
}

#[tokio::test]
async fn snapshot_and_price_updates_keep_their_home_conversions()
-> Result<(), Box<dyn std::error::Error>> {
    let snapshot = json!([
        {"currency":"EUR","accountGain":"1.1900","accountLoss":"1.2100","positionValue":"1.2000",
         "unrealizedAccountGain":"1.18990000000000000001","unrealizedAccountLoss":"1.2101"},
        {"currency":"USD","positionValue":"1"}
    ]);
    let records = format!(
        r#"{{"type":"PRICE","instrument":"EUR_USD","closeoutBid":"1.2000"}}
{{"homeConversions":{snapshot}}}
{{"type":"HEARTBEAT","time":"2026-01-01T00:00:00Z"}}
{{"type":"PRICE","instrument":"EUR_USD","closeoutBid":"1.2050"}}
{{"homeConversions":[{{"currency":"EUR","positionValue":"1.2050"}}]}}
"#
    );
    let mut stream = pricing_stream(&records).await?;
    assert!(
        matches!(stream.next_event().await, Some(Ok(PriceStreamEvent::Price(price))) if price.closeout_bid == Some(Decimal::new(12000, 4)))
    );
    let PriceStreamEvent::HomeConversions(rows) = stream
        .next_event()
        .await
        .ok_or("missing snapshot conversions")??
    else {
        return Err("expected snapshot conversions".into());
    };
    assert_eq!(serde_json::to_value(rows)?, snapshot);
    assert!(matches!(
        stream.next_event().await,
        Some(Ok(PriceStreamEvent::Heartbeat(_)))
    ));
    assert!(
        matches!(stream.next_event().await, Some(Ok(PriceStreamEvent::Price(price))) if price.closeout_bid == Some(Decimal::new(12050, 4)))
    );
    let PriceStreamEvent::HomeConversions(rows) =
        stream.next_event().await.ok_or("missing conversions")??
    else {
        return Err("expected updated conversions".into());
    };
    assert_eq!(
        serde_json::to_value(rows)?,
        json!([{"currency":"EUR","positionValue":"1.2050"}])
    );
    Ok(())
}

#[tokio::test]
async fn malformed_conversions_lose_only_their_own_record() -> Result<(), Box<dyn std::error::Error>>
{
    let invalid = [
        r#"{"type":null,"homeConversions":[]}"#,
        r#"{"type":"UNKNOWN","homeConversions":[]}"#,
        r#"{"homeConversions":{}}"#,
        r#"{"homeConversions":[{}]}"#,
        r#"{"homeConversions":[["EUR"]]}"#,
        r#"{"homeConversions":[{"currency":"EUR"},{"currency":"USD","accountGain":"bad"}]}"#,
    ];
    let records = format!("{}\n{{\"type\":\"HEARTBEAT\"}}\n", invalid.join("\n"));
    let mut stream = pricing_stream(&records).await?;
    for record in invalid {
        assert!(
            matches!(
                stream.next_event().await,
                Some(Err(Error::StreamRecordLoss { .. }))
            ),
            "{record}"
        );
    }
    assert!(matches!(
        stream.next_event().await,
        Some(Ok(PriceStreamEvent::Heartbeat(_)))
    ));
    Ok(())
}
