// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! Summarize Practice history without printing account values or provider errors.

use oanda_client::{
    AccountID, Client, Error, OperationError, PayloadCompleteness, PayloadEvent, TransactionID,
    models::{ConversionFactor, Transaction},
    transactions::{TransactionsByIdRangeQuery, TransactionsSinceIdQuery},
};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Counts = BTreeMap<String, usize>;

fn count(counts: &mut Counts, label: String) {
    *counts.entry(label).or_default() += 1;
}

fn id(number: u64) -> Result<TransactionID, &'static str> {
    TransactionID::new(number.to_string()).map_err(|_| "invalid transaction cursor")
}

#[derive(Deserialize)]
struct Page {
    transactions: Vec<Value>,
}

pub(super) async fn read(
    client: &Client,
    account: &AccountID,
    mut after: u64,
) -> Result<Counts, &'static str> {
    let last = client
        .account_summary(account)
        .await
        .map_err(|_| "Practice summary failed")?
        .body
        .last_transaction_id
        .and_then(|id| id.as_str().parse().ok())
        .ok_or("missing or invalid history bound")?;
    let (client, mut capture) = client
        .with_payload_capture(16 * 1024 * 1024)
        .map_err(|_| "cannot capture history")?;
    let mut report = Report::default();
    // Only use sinceid for the final page. It has no upper bound or page size.
    while after < last {
        let end = after.saturating_add(500).min(last);
        let result = if end == last {
            client
                .transactions_since_id(
                    account,
                    &TransactionsSinceIdQuery {
                        id: id(after)?,
                        r#type: None,
                    },
                )
                .await
                .map(|_| ())
        } else {
            client
                .transactions_by_id_range(
                    account,
                    &TransactionsByIdRangeQuery {
                        from: id(after + 1)?,
                        to: id(end)?,
                        r#type: None,
                    },
                )
                .await
                .map(|_| ())
        };
        // One bad row can prevent decoding the entire typed response.
        if !matches!(
            result,
            Ok(())
                | Err(OperationError::ResponseUnreadable {
                    source: Error::Decode(_),
                    ..
                })
        ) {
            return Err("Practice history read failed");
        }
        let Some(PayloadEvent::Payload(payload)) = capture.try_recv() else {
            return Err("history capture lost");
        };
        if payload.status() != 200 || payload.completeness() != PayloadCompleteness::Complete {
            return Err("incomplete history capture");
        }
        let page: Page =
            serde_json::from_slice(payload.body()).map_err(|_| "invalid history response")?;
        report.page(page, after, end, last)?;
        after = end;
    }
    Ok(report.finish())
}

// Only provider-shaped labels may enter the report. Never include JSON values or errors.
fn label(value: &Value) -> &str {
    value
        .as_str()
        .filter(|s| {
            s.len() <= 80
                && s.starts_with(|c: char| c.is_ascii_uppercase())
                && s.bytes()
                    .all(|b| b.is_ascii_uppercase() || b == b'_' || b.is_ascii_digit())
        })
        .unwrap_or("<unknown>")
}

fn field(key: &str) -> &str {
    if key.len() <= 80
        && key.starts_with(|c: char| c.is_ascii_alphabetic())
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        key
    } else {
        "<redacted>"
    }
}

fn missing(raw: &Value, typed: &Value, kind: &str, path: &str, counts: &mut Counts) {
    match raw {
        Value::Object(object) => {
            for (key, child) in object {
                let path = format!("{path}/{}", field(key));
                if typed.get(key).is_none() {
                    let outcome = if child.is_null() {
                        "omitted null"
                    } else {
                        "missing"
                    };
                    count(counts, format!("{kind} {outcome} {path}"));
                }
                missing(child, &typed[key], kind, &path, counts);
            }
        }
        Value::Array(array) => {
            for (index, child) in array.iter().enumerate() {
                missing(child, &typed[index], kind, &format!("{path}[]"), counts);
            }
        }
        _ => {}
    }
}

// Use the public model's exact decimal reader even for an unfamiliar cost field.
fn amount(value: &Value) -> Option<Decimal> {
    serde_json::from_value::<ConversionFactor>(json!({"factor":value}))
        .ok()?
        .factor
}

// Align mantissas explicitly. Decimal arithmetic can round when the result needs more digits.
fn balance_terms(fill: &Value, previous: Option<Decimal>) -> Option<[Decimal; 6]> {
    Some([
        amount(&fill["accountBalance"])?,
        previous?,
        amount(&fill["pl"])?,
        amount(&fill["financing"])?,
        amount(&fill["commission"])?,
        amount(&fill["guaranteedExecutionFee"])?,
    ])
}

fn residual(base: Option<&[Decimal; 6]>, adjustment: Decimal) -> Option<i128> {
    let terms = base?.iter().chain([&adjustment]);
    let scale = terms.clone().map(Decimal::scale).max()?;
    terms
        .zip([1, -1, -1, -1, 1, 1, -1])
        .try_fold(0_i128, |sum, (term, sign)| {
            let factor = 10_i128.checked_pow(scale - term.scale())?;
            sum.checked_add(term.mantissa().checked_mul(factor)?.checked_mul(sign)?)
        })
}

fn comparison(base: Option<&[Decimal; 6]>, cost: Decimal) -> &'static str {
    match residual(base, cost) {
        Some(0) => "match",
        Some(_) => "difference",
        None => "unavailable",
    }
}

const COSTS: [&str; 4] = [
    "homeConversionCost",
    "plHomeConversionCost",
    "baseFinancingHomeConversionCost",
    "guaranteedExecutionFeeHomeConversionCost",
];

#[derive(Default)]
struct Report {
    counts: Counts,
    previous: Option<Decimal>,
    objects: Counts,
    present: Counts,
    names: BTreeSet<String>,
}

impl Report {
    fn page(&mut self, page: Page, after: u64, end: u64, last: u64) -> Result<(), &'static str> {
        let mut ordered = BTreeMap::new();
        for row in page.transactions {
            let number = row["id"]
                .as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or("missing or invalid history id")?;
            if number > last && end == last {
                continue;
            }
            if number <= after || number > end || ordered.insert(number, row).is_some() {
                return Err("duplicate or out-of-range transaction");
            }
        }
        if end == last && !ordered.contains_key(&last) {
            return Err("history did not reach the account summary bound");
        }
        for row in ordered.into_values() {
            self.transaction(&row);
        }
        Ok(())
    }

    fn transaction(&mut self, row: &Value) {
        let kind = label(&row["type"]);
        count(&mut self.counts, format!("{kind} transactions"));
        match Transaction::deserialize(row).and_then(serde_json::to_value) {
            Ok(typed) => missing(row, &typed, kind, "", &mut self.counts),
            Err(_) => count(&mut self.counts, format!("{kind} decode failure")),
        }
        if kind == "ORDER_FILL" {
            let group = format!("{} {}", label(&row["reason"]), label(&row["instrument"]));
            let terms = balance_terms(row, self.previous);
            let base = comparison(terms.as_ref(), Decimal::ZERO);
            count(&mut self.counts, format!("{group} balance base {base}"));
            self.costs(terms.as_ref(), row, &group, "");
            for name in ["tradeOpened", "tradeReduced"] {
                if let Some(trade) = row.get(name) {
                    self.costs(terms.as_ref(), trade, &group, &format!("/{name}"));
                }
            }
            if let Some(closed) = row["tradesClosed"].as_array() {
                for trade in closed {
                    self.costs(terms.as_ref(), trade, &group, "/tradesClosed[]");
                }
            }
        }
        if row.get("accountBalance").is_some() || kind == "ORDER_FILL" {
            self.previous = amount(&row["accountBalance"]);
        }
    }

    fn costs(&mut self, terms: Option<&[Decimal; 6]>, object: &Value, group: &str, path: &str) {
        let Some(fields) = object.as_object() else {
            return;
        };
        count(&mut self.objects, format!("{group} {path}"));
        for (key, value) in fields {
            if key != "homeConversionCost" && !key.ends_with("HomeConversionCost") {
                continue;
            }
            if field(key) != key {
                count(&mut self.counts, format!("{group} {path}/<redacted> cost"));
                continue;
            }
            self.names.insert(key.to_owned());
            let location = format!("{path}/{key}");
            let name = format!("{group} {location}");
            count(&mut self.present, name.clone());
            let Some(cost) = amount(value) else {
                count(&mut self.counts, format!("{name} unreadable"));
                continue;
            };
            let class = if cost.is_zero() { "zero" } else { "nonzero" };
            count(&mut self.counts, format!("{name} {class}"));
            for (sign, adjustment) in [("+", cost), ("-", -cost)] {
                let outcome = comparison(terms, adjustment);
                count(
                    &mut self.counts,
                    format!("{group} balance {sign}{location} {outcome}"),
                );
            }
        }
    }

    fn finish(mut self) -> Counts {
        // A previously unseen field can first appear on the last page.
        self.names.extend(COSTS.map(str::to_owned));
        for (path, total) in self.objects {
            for field in &self.names {
                let name = format!("{path}/{field}");
                let present = self.present.get(&name).copied().unwrap_or_default();
                self.counts
                    .insert(format!("{name} absent"), total - present);
            }
        }
        self.counts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support::{fixture_client, http, servers};
    use serde_json::{Value, json};

    fn page(body: &Value) -> Vec<u8> {
        http("200 OK", "application/json", &body.to_string())
    }

    #[test]
    fn balance_adjustments_do_not_round_or_substitute_missing_evidence() {
        let fill = json!({"accountBalance":"100.45","pl":1,"financing":"-0.25",
            "commission":"0.20","guaranteedExecutionFee":"0.05"});
        let terms = balance_terms(&fill, Some(Decimal::from(100))).unwrap();
        assert_eq!(comparison(Some(&terms), Decimal::ZERO), "difference");
        assert_eq!(comparison(Some(&terms), Decimal::new(-5, 2)), "match");
        assert_eq!(comparison(Some(&terms), Decimal::new(5, 2)), "difference");
        assert_eq!(comparison(None, Decimal::ZERO), "unavailable");
        let mut huge = terms;
        huge[0] = Decimal::MAX;
        assert_eq!(comparison(Some(&huge), Decimal::new(1, 28)), "unavailable");
    }

    #[test]
    fn duplicate_ids_refuse_the_page_before_any_counts_change() {
        let mut report = Report::default();
        let page = Page {
            transactions: vec![json!({"id":"1"}), json!({"id":"1"})],
        };
        assert_eq!(
            report.page(page, 0, 1, 1),
            Err("duplicate or out-of-range transaction")
        );
        assert!(report.counts.is_empty());
    }

    #[test]
    fn malformed_labels_and_keys_do_not_leak_into_the_report() {
        let mut report = Report::default();
        report.transaction(
            &json!({"type":"ORDER_FILL", "reason":"MARKET_ORDER\nprivate",
            "instrument":"101-001-1-001", "tradeReduced":{"private/path":"sensitive",
             "private/oneHomeConversionCost":1, "private/twoHomeConversionCost":2,
             "plHomeConversionCost":"sensitive"}}),
        );
        let counts = report.finish();
        assert_eq!(
            counts["<unknown> <unknown> /tradeReduced/plHomeConversionCost unreadable"],
            1
        );
        assert_eq!(
            counts["<unknown> <unknown> /tradeReduced/<redacted> cost"],
            2
        );
        assert!(
            counts.keys().all(|s| !s.contains("private")
                && !s.contains("101-001")
                && !s.contains("sensitive"))
        );
    }

    #[tokio::test]
    async fn captured_history_keeps_good_rows_after_a_decode_failure() {
        let account = AccountID::new("fixture-account").unwrap();
        let (url, requests) = servers(vec![
            page(&json!({"lastTransactionID":"503"})),
            page(&json!({"transactions":[
                {"type":"TRANSFER_FUNDS","id":"500","accountBalance":"9876.50"}
            ]})),
            page(&json!({"transactions":[
                {"type":"ORDER_FILL","id":"503","accountBalance":"9877.25",
                 "pl":"1.40","financing":"-0.10","commission":"0.50","guaranteedExecutionFee":"0.10",
                 "reason":"LIMIT_ORDER","instrument":"EUR_GBP","homeConversionCost":"0.05",
                 "tradeOpened":{"newField":"private","emptyField":null,"newHomeConversionCost":0},
                 "tradesClosed":[{"extra":true},{"extra":false,"plHomeConversionCost":"0.00"}]},
                {"type":"MARKET_ORDER","id":"502","units":"private"},
                {"type":"ORDER_FILL","id":"504","price":"private"},
                {"type":"ORDER_FILL","id":"501","accountBalance":"9876.55",
                 "reason":"LIMIT_ORDER","instrument":"EUR_GBP","price":"private",
                 "tradeOpened":{"guaranteedExecutionFeeHomeConversionCost":"-0.5"}}
            ]})),
        ]).await;
        let report = read(&fixture_client(url), &account, 0).await.unwrap();
        assert_eq!(report["MARKET_ORDER decode failure"], 1);
        assert_eq!(report["ORDER_FILL decode failure"], 1);
        assert_eq!(report["ORDER_FILL missing /tradeOpened/newField"], 1);
        assert_eq!(report["ORDER_FILL omitted null /tradeOpened/emptyField"], 1);
        assert_eq!(report["ORDER_FILL missing /tradesClosed[]/extra"], 2);
        let count = |label| report[&format!("LIMIT_ORDER EUR_GBP {label}")];
        assert_eq!(count("/homeConversionCost nonzero"), 1);
        assert_eq!(count("/homeConversionCost absent"), 1);
        assert_eq!(count("/tradeOpened/newHomeConversionCost zero"), 1);
        assert_eq!(count("/tradeOpened/newHomeConversionCost absent"), 1);
        assert_eq!(count("/tradesClosed[]/plHomeConversionCost absent"), 1);
        assert_eq!(count("/tradesClosed[]/plHomeConversionCost zero"), 1);
        assert_eq!(count("balance base match"), 1);
        assert_eq!(count("balance base unavailable"), 1);
        assert_eq!(count("balance +/homeConversionCost difference"), 1);
        for key in report.keys() {
            assert!(
                !["private", "fixture-account", "9876", "9877", "503", "0.05"]
                    .iter()
                    .any(|secret| key.contains(secret))
            );
        }
        let requests = requests.await.unwrap();
        assert!(
            requests[1].starts_with(
                "GET /v3/accounts/fixture-account/transactions/idrange?from=1&to=500 "
            )
        );
        assert!(
            requests[2]
                .starts_with("GET /v3/accounts/fixture-account/transactions/sinceid?id=500 ")
        );
    }
}
