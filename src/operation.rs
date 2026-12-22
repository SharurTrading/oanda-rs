// SPDX-FileCopyrightText: 2026 Kevin Monaghan
// SPDX-License-Identifier: MIT-0

//! The names of the operations this client can perform.

/// Declares each operation once, so its variant and its name cannot drift apart.
macro_rules! operations {
    ($($(#[$doc:meta])* $variant:ident => $name:literal,)+) => {
        /// The client operation a captured payload answered.
        ///
        /// Every variant is named after the [`Client`](crate::Client) method that sent the request.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum Operation {
            $($(#[$doc])* $variant,)+
        }

        impl Operation {
            /// The name of the [`Client`](crate::Client) method, such as `close_trade`.
            #[must_use]
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)+
                }
            }

            #[cfg(test)]
            const ALL: &[Self] = &[$(Self::$variant,)+];
        }
    };
}

operations! {
    /// [`Client::list_accounts`](crate::Client::list_accounts).
    ListAccounts => "list_accounts",
    /// [`Client::account_details`](crate::Client::account_details).
    AccountDetails => "account_details",
    /// [`Client::account_summary`](crate::Client::account_summary).
    AccountSummary => "account_summary",
    /// [`Client::account_instruments`](crate::Client::account_instruments).
    AccountInstruments => "account_instruments",
    /// [`Client::configure_account`](crate::Client::configure_account).
    ConfigureAccount => "configure_account",
    /// [`Client::account_changes`](crate::Client::account_changes).
    AccountChanges => "account_changes",
    /// [`Client::create_order`](crate::Client::create_order).
    CreateOrder => "create_order",
    /// [`Client::list_orders`](crate::Client::list_orders).
    ListOrders => "list_orders",
    /// [`Client::list_pending_orders`](crate::Client::list_pending_orders).
    ListPendingOrders => "list_pending_orders",
    /// [`Client::order_details`](crate::Client::order_details).
    OrderDetails => "order_details",
    /// [`Client::replace_order`](crate::Client::replace_order).
    ReplaceOrder => "replace_order",
    /// [`Client::cancel_order`](crate::Client::cancel_order).
    CancelOrder => "cancel_order",
    /// [`Client::update_order_client_extensions`](crate::Client::update_order_client_extensions).
    UpdateOrderClientExtensions => "update_order_client_extensions",
    /// [`Client::list_trades`](crate::Client::list_trades).
    ListTrades => "list_trades",
    /// [`Client::list_open_trades`](crate::Client::list_open_trades).
    ListOpenTrades => "list_open_trades",
    /// [`Client::trade_details`](crate::Client::trade_details).
    TradeDetails => "trade_details",
    /// [`Client::close_trade`](crate::Client::close_trade).
    CloseTrade => "close_trade",
    /// [`Client::update_trade_client_extensions`](crate::Client::update_trade_client_extensions).
    UpdateTradeClientExtensions => "update_trade_client_extensions",
    /// [`Client::set_trade_dependent_orders`](crate::Client::set_trade_dependent_orders).
    SetTradeDependentOrders => "set_trade_dependent_orders",
    /// [`Client::list_positions`](crate::Client::list_positions).
    ListPositions => "list_positions",
    /// [`Client::list_open_positions`](crate::Client::list_open_positions).
    ListOpenPositions => "list_open_positions",
    /// [`Client::position_details`](crate::Client::position_details).
    PositionDetails => "position_details",
    /// [`Client::close_position`](crate::Client::close_position).
    ClosePosition => "close_position",
    /// [`Client::list_transactions`](crate::Client::list_transactions).
    ListTransactions => "list_transactions",
    /// [`Client::transaction_details`](crate::Client::transaction_details).
    TransactionDetails => "transaction_details",
    /// [`Client::transactions_by_id_range`](crate::Client::transactions_by_id_range).
    TransactionsByIdRange => "transactions_by_id_range",
    /// [`Client::transactions_since_id`](crate::Client::transactions_since_id).
    TransactionsSinceId => "transactions_since_id",
    /// [`Client::stream_transactions`](crate::Client::stream_transactions).
    StreamTransactions => "stream_transactions",
    /// [`Client::latest_candles`](crate::Client::latest_candles).
    LatestCandles => "latest_candles",
    /// [`Client::pricing`](crate::Client::pricing).
    Pricing => "pricing",
    /// [`Client::stream_pricing`](crate::Client::stream_pricing).
    StreamPricing => "stream_pricing",
    /// [`Client::instrument_candles`](crate::Client::instrument_candles).
    InstrumentCandles => "instrument_candles",
    /// [`Client::fetch_page`](crate::Client::fetch_page), whatever list operation offered the link.
    FetchPage => "fetch_page",
}

#[cfg(test)]
// Fixture failures are clearer as panics.
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn names_are_exactly_the_coverage_ledger_methods_and_the_pagination_helper() {
        let ledger =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/coverage.json"))
                .expect("coverage ledger");
        let ledger: serde_json::Value = serde_json::from_str(&ledger).expect("ledger JSON");
        let mut expected: BTreeSet<&str> = ledger["operations"]
            .as_array()
            .expect("ledger operations")
            .iter()
            .map(|operation| {
                operation["public_method"]
                    .as_str()
                    .expect("ledger public method")
            })
            .collect();
        expected.insert("fetch_page");
        let actual: BTreeSet<&str> = Operation::ALL
            .iter()
            .map(|operation| operation.as_str())
            .collect();
        assert_eq!(actual, expected);
        assert_eq!(actual.len(), Operation::ALL.len(), "names are unique");
    }
}
