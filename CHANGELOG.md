<!--
SPDX-FileCopyrightText: 2026 Kevin Monaghan
SPDX-License-Identifier: MIT-0
-->

# Changelog

All notable changes will be documented here. This project follows Semantic Versioning after its
first public release.

## [6.0.0] - 2026-12-31

This major release changes how explicit exits interact with account reconciliation,
boxes decoded rejection bodies, adds fields to public models and tightens request paths.
See [Upgrading from 5.x](https://github.com/SharurTrading/oanda-rs#upgrading-from-5x).

- Breaking for callers that use the concrete error payload type. A definitive rejection now
  carries `Supplied<Box<R>>`. Only a decoded body allocates space for the rejection model.
  The endpoint signatures still return `OperationError<R>`.
- Keep OANDA's `RequestID` in `ResponseDiagnostics` on REST and stream refusals, rate limits,
  redirects and ambiguous mutations. REST reads return `OperationError::ResponseUnreadable`
  with status, diagnostics and cause for failed body reads outside definitive rejections,
  invalid success bodies and readable but unusable next links. A truncated definitive
  rejection remains `RejectedUnreadable`. Invalid rejection JSON remains `Rejected` with
  an `Undecoded` body. A non-text Link header leaves pagination `Undecoded`.
- Validate next links against the same rules as `fetch_page`, including fragments and
  userinfo. An accepted mutation retains its body with `Undecoded` pagination. An
  undecodable mutation success body still leaves the outcome ambiguous.
- Preserve REST capacity when an account fence or in-flight mutation blocks a request.
  HTTP 429 on either transport starts a shared cooldown before any response body read.
  Stream starts wait for expiry without consuming REST capacity or a stream slot.
- Keep the stream silence deadline across cancelled reads. Accept a 1 MiB record when
  its CRLF delimiter is split across HTTP reads.
- `MarketOrderRejectTransaction.instrument` is now `Option<InstrumentName>`. A rejected
  trade close can name only the trade. Preserve the missing instrument on history reads.
- Add optional exact `home_conversion_cost` to daily, position and open-trade financing
  and to dividend adjustments and their open-trade details. The three financing models
  also gain `base_home_conversion_cost`. Update struct literals for these new fields.
- Refuse the exact transaction route names `idrange`, `sinceid` and `stream` in
  `transaction_details` before sending. Exhaustive matches on `InvalidIdKind` must also cover
  `ReservedTransactionRoute`.
- Deliver untagged pricing conversion records as `PriceStreamEvent::HomeConversions`.
  `HomeConversions` gains optional `unrealized_account_gain` and `unrealized_account_loss`
  fields observed on Practice. Code using struct literals must supply them.
- Bound decimal parsing to 35 bytes after removing redundant integer and exponent padding.
  Long runs of leading zeros no longer exhaust the stack in debug builds.
- The packaged tests run without the OpenAPI snapshot. The two suites that compare against
  that snapshot run in repository CI, which also tests the unpacked crate.
- Add an ignored, read-only Practice history probe for missing transaction fields, conversion
  costs and balance comparisons. The report contains counts and no account values.

- Breaking behavior change. Explicit order cancellation and position or trade closes may be
  sent while another mutation is pending or the account needs reconciliation. Each is still
  single-attempt and subject to shared rate limits. Ordinary mutations remain blocked until
  all in-flight mutations finish and any uncertain outcomes are reconciled.
  Use `Client::begin_reconciliation` before the read and `Reconciliation::acknowledge` after it
  to avoid clearing a concurrent exit's newer uncertainty.

- Breaking: an operation refuses an account, order, trade, transaction or instrument identifier
  that is `.` or `..` when its request path would name it, with the new
  `Error::InvalidIdentifier(InvalidId)`. No request is sent, no request capacity is used and the
  account is not fenced. A URL resolves these spellings as navigation, so
  `cancel_order` with the specifier `..` sent `PUT /v3/accounts/{account}/cancel`.
  Handle `InvalidIdKind::DotSegment` in exhaustive matches. Construction and decoding still
  preserve these identifiers. Apart from the reserved transaction routes, other identifiers
  keep their exact paths, including `@.`, `@..`
  and names that contain `/`, `\`, `%`, `?` or `#`, which are percent-encoded. `InvalidId` now
  converts into `Error`.
- Add `Client::with_payload_capture(max_bytes)`, which derives a client handle and a
  `PayloadReceiver` that delivers the exact bytes of every REST response and stream record,
  including rejections, heartbeats and anything that cannot be decoded, so fields this crate
  does not model and the spelling of numbers are preserved. Each `Payload` names its
  `Operation`, request path, HTTP status, `RequestID` and `StreamPosition`, and
  `PayloadCompleteness` marks bodies that were too large, cut short, abandoned or, for 3xx
  and 429 answers, not read. The handle shares admission, fences and connections with the
  client it came from. The queue is bounded and a call never waits for room in it; payloads that
  do not fit are reported in place as `PayloadEvent::Lost`. Bytes this client had not read when a
  stream was cut are neither delivered nor reported. Capture is off unless a handle asks for it,
  and existing results, errors and requests are unchanged. Bodies contain account data.
- Breaking for code that builds these models field by field: order reads, order transactions and
  the stop details of an order keep four fields OANDA sends without defining them, observed on
  Practice only, each optional. `trigger_mode` (`OrderTriggerMode`) is on stop, stop-loss and
  trailing-stop orders, their transactions, `StopLossDetails` and `TrailingStopLossDetails`; `partial_fill`
  (`OrderPartialFill`) is on limit, stop and market-if-touched orders and their transactions;
  `closed_trade_id` and `trade_close_transaction_id` are on `OrderCancelTransaction`. A spelling
  this crate does not know is kept as `Unknown`. A request whose stop details state any
  `trigger_mode` is refused before it is sent with `Error::InvalidInput`; clear the field in
  details copied from a reply.
- Always write amounts as exact decimal strings. The format came from `rust_decimal`, so a crate
  elsewhere in the same build that enabled its `serde-float` feature made this client send
  prices, units, distances, the margin rate and candle-query units as floating-point numbers,
  which could be rounded: units of `0.1234567890123456789012345678` were sent as
  `0.12345678901234569`. Requests and serialized models no longer depend on the features other
  crates enable. Builds without that feature write the same bytes as before.
- Refuse malformed decimal text that was previously read as a number: digit-separating
  underscores (`"1_2"` decoded as 12) and a doubly signed exponent (`"1e-+2"` decoded as
  0.01). Prices, units, balances and closeout quantities accept only an optional sign,
  digits with an optional fraction or a fraction alone, and an optional signed exponent. A
  malformed value is the existing decoding failure: in a successful mutation response it is
  `Error::AmbiguousMutation` and fences the account, in a rejection the body is
  `Supplied::Undecoded`, and in a stream record it is `Error::StreamRecordLoss`.
- `TradeCloseoutUnits` and `PositionCloseoutUnits` decode exponent notation such as
  `"1e3"` exactly, as every other decimal field already did.

## [5.0.0] - 2026-11-29

This major release moves the timestamp surface from `chrono::DateTime<Utc>` to
`jiff::Timestamp`: `Timestamp::new`, `Timestamp::into_inner` and the `From` conversion
change type, and `InvalidTimestamp` gains the `LeapSecond` variant. It adds the `jiff`
dependency and drops `chrono` from the direct dependency tree. Code that constructs,
unwraps or exhaustively matches these surfaces needs source changes; the wire format is
unchanged. See the
[4.x upgrade guide](https://github.com/SharurTrading/oanda-rs#upgrading-from-4x) for
downstream changes.

- Breaking. `Timestamp::new`, `Timestamp::into_inner`, and the `From` conversion now
  use `jiff::Timestamp`. The wire accepts RFC3339 and exact signed Unix decimals and
  continues to write UTC with nine fractional digits. Leap seconds return
  `InvalidTimestamp::LeapSecond`.
- Add `ClientBuilder::wall_clock` for applications that supply the UTC clock used to
  interpret an HTTP-date `Retry-After`. Cooldown deadlines remain monotonic and
  retain the full duration to the stated date, up to the existing cap.

## [4.1.0] - 2026-11-03

- Add `Error::StreamRecordLoss { cause }` for a consumed, complete newline-delimited
  record whose payload cannot be decoded. Live streams and finite buffered prefixes
  preserve later records in order after this error. Callers own continuity recovery.
  REST decoding errors, resource limits, timeouts, transport failures and incomplete
  finite tails retain their terminal behavior.

## [4.0.0] - 2026-10-26

This major release types HTTP redirects and attaches edge-network response diagnostics to
every HTTP answer reported as an error, which adds a field to existing error variants. See the
[3.x upgrade guide](https://github.com/SharurTrading/oanda-rs#upgrading-from-3x) for downstream
changes.

- Breaking: an HTTP 3xx answer is the new `Error::Redirected { status, location,
  request_id, diagnostics }` on REST calls (as `OperationError::Client`) and stream opens,
  instead of `OperationError::Rejected`, `Error::AmbiguousMutation` or `Error::Provider`.
  Redirects are still never followed, so the bearer token is never sent to the target.
  `location` is a `Supplied<RedirectTarget>` holding only the scheme, host, non-default
  port and path of the `Location` header, resolved against the request URL when relative;
  its userinfo, query and fragment are discarded and never rendered. A 3xx answer to a
  mutation means the request was not executed at its URL, so it no longer fences the
  account.
- Breaking: `OperationError::Rejected`, `OperationError::RejectedUnreadable`,
  `Error::Provider`, `Error::Redirected`, `Error::AmbiguousMutation` and
  `Error::ProviderRateLimitedInvariant` carry `diagnostics: Box<ResponseDiagnostics>`,
  the `Server`, `CF-RAY` and `cf-mitigated` response headers as `Supplied<String>`. They
  let a caller tell an answer from an edge network, such as a bot-management challenge,
  from one by OANDA's servers. The client only reports them; it reads no cookies and does
  not act on a challenge. Patterns that list every field of these variants need `..` or
  the new field.
- Add `Error::ProviderUnreadable { status, request_id, diagnostics, source }`. A refused
  stream open whose body cannot be read within local limits keeps its status, `RequestID`
  and diagnostics, with the read failure as `source`, instead of collapsing to
  `Error::Transport` or `Error::ResponseTooLarge`.
- Breaking: `Error::ProviderRateLimited` is now a struct variant,
  `ProviderRateLimited { diagnostics }`; match it as `ProviderRateLimited { .. }`.
- Breaking: `Error::AmbiguousMutation` also carries `status: Option<u16>`, the HTTP status
  of the answer that left the outcome uncertain, or `None` when no response arrived (its
  diagnostics are then all `Absent`). Its ambiguity is unchanged: the account is still
  fenced until the caller acknowledges reconciliation.
- Update the pinned lockfile to rustls-webpki 0.103.16 and webpki-root-certs 1.0.10 for
  RUSTSEC-2026-0382 and RUSTSEC-2026-0383 (distrusted emSign intermediates and root).
  Lockfile-only: the published crate never pins transitive versions, so consumers resolve the
  fixed versions through their own lockfiles.

## [3.0.0] - 2026-10-20

This major release contains source-breaking API corrections from the Rust idioms audit.
See the [2.x upgrade guide](https://github.com/SharurTrading/oanda-rs#upgrading-from-2x)
for downstream changes.

- Breaking: the nine endpoint rejection DTOs require `error_message: String` and no longer
  implement `Default`. A nonempty rejection body missing that documented required field is
  `Supplied::Undecoded`; the separately readable provider reason is still preserved.
- Breaking: close request quantities use `TradeCloseoutUnits` and `PositionCloseoutUnits`
  instead of strings. Use `All`, `Units(Decimal)`, or position-only `None`; omission retains
  OANDA's `ALL` default. Response closeout quantities use `TradeCloseoutUnits`, retaining
  negative provider evidence while outgoing admission rejects nonpositive quantities.
- Breaking: mutation fence errors carry `AccountID`, response metadata carries
  `Supplied<RequestID>`, and the two inconsistent transaction `client_trade_id` fields use
  `ClientID`. Fixed-price `trade_state` fields use the preserving `TradeState` enum.
- Breaking: `ApiResponse<T>` no longer dereferences to `T`; access response fields through
  `.body`. Timestamp parsing returns `InvalidTimestamp`; `InvalidId` retains the rejected
  spelling and exposes an `InvalidIdKind` through `kind()`.
- Add `Timestamp::new` and `From<DateTime<Utc>>`. Parse signed Unix fractions exactly,
  reject excess fractional precision rather than truncate, and avoid temporary timestamp
  strings during fractional parsing and serialization.
- Validate typed request DTOs before serialization, rate admission, account reservation,
  or network access. Request construction uses named parts and one prepared wire value,
  replacing URL-suffix and JSON-key dispatch. Invalid requests preserve input and admission
  state. Partial dependent-order modifications may omit both trigger fields to inherit the
  existing value, but cannot supply both price and distance.
- Fail serialization of standalone `Patch::Unchanged` instead of turning omission into
  cancellation. Existing dependent-order fields continue to omit it. Reject conflicting
  explicit order and transaction type discriminators instead of silently replacing them.
- Accept an omitted position-close body as the documented `ALL` defaults for both sides.
  To close only one side, explicitly use `PositionCloseoutUnits::None` on the other side;
  no live probe of omitted sides was performed.
- Preserve definitive rejections when body reading fails through
  `OperationError::RejectedUnreadable { status, request_id, source }`; such outcomes do not
  fence the account. A decoded mutation success retains its body when pagination metadata
  is unusable. Internal lock failures are typed invariant errors. A failed cooldown
  installation retains HTTP 429 through `Error::ProviderRateLimitedInvariant`, disarms the
  mutation guard, and leaves cooldown state unchanged.
- Check the mutation fence before inserting an in-flight reservation, so a lock failure
  cannot leave a reservation without an owning guard.
- Zeroize the library-owned bearer-token string on builder/client owner drop, using the
  existing pinned `zeroize` crate as a direct dependency. This does not erase copies owned
  by the caller or HTTP transport and requires human dependency/credential review.
- Declare scalar enum spellings once, preserving all existing documented variants and
  unknown spellings; add an independent pinned-spec scalar completeness check with explicit
  website drift. Replace source-text tagged-fixture scanning with shared fixture values.
- Decode stream records from borrowed buffers before compaction, retaining record limits,
  ordering, backlog handling, and explicit gaps. Name the local heartbeat timeout.
- Remove stale import and module-wide lint suppressions; document endpoint errors, unknown
  enum behavior, and close defaults. Compile README examples as doctests, run credential-free
  examples in CI, share integration-test transport helpers, and remove global panic-hook
  manipulation from negative tests.
- Commit the historical Rust idiom audit and record every final disposition, including
  retained provider-native naming, valid query defaults, and schema-faithful ambiguous fields.

## [2.0.0] - 2026-10-18

- Add consuming `HttpStream::close` and the move-only, fused `BufferedEvents` iterator.
  Closing releases the response and stream lease synchronously, then permits decoding
  exactly the already buffered prefix without any network reads or runtime.
- Add explicit `IncompleteStreamRecord { bytes }` and `StreamAlreadyEnded` errors.
  An unterminated tail, malformed or oversized record, or already-ended generation
  cannot be mistaken for a clean buffered drain. Existing stream bounds and decoder
  ordering remain unchanged. This local cut does not establish venue completeness.

- Breaking: `MarketOrderRejectTransaction::units` is now `Option<Decimal>`. OANDA omits `units`
  from the `CLOSEOUT_POSITION_DOESNT_EXIST` reject of a `close_position` on a side that is
  already flat, although the website marks it required. Every transaction read covering such a
  reject (by id, since id, id range and the transaction stream) and the `close_position`
  rejection body embedding it failed to decode; they now decode with the units absent.
- Add synthetic fixtures in the observed shape of that close and decode them through every
  read that carries them.
- Breaking: `OrderFillTransaction` gains `requested_units`, `pl_home_conversion_cost`,
  `base_financing_home_conversion_cost`, `guaranteed_execution_fee_home_conversion_cost` and
  `home_conversion_cost`, and `TradeReduce` gains the four conversion costs. OANDA sends these
  on fills but documents none of them, so they were dropped on decode. Each is an optional exact
  `Decimal`. Code building either struct with a literal must add the fields.
- Breaking: `Account` and `AccountSummary` gain `last_order_fill_timestamp`. The website omits
  `lastOrderFillTimestamp`, but the pinned OpenAPI spec documents it and OANDA's own v20
  clients read it, so it was dropped on decode. Code building either struct with a literal must
  add the field.
- Breaking: `TradeOpen` gains `guaranteed_execution_fee_home_conversion_cost`. OANDA sends it
  on the `tradeOpened` entry of an opening fill but does not document it, so it was dropped on
  decode. It is an optional exact `Decimal`: a stated zero is `Some(0)`, an absent field `None`.
  Code building `TradeOpen` with a literal must add the field.
- Expand the behaviour guide with the reconciliation fence, position-close and
  dependent-cancel behaviour, stream-open failures, and the read-ahead-of-stream
  comparison recorded on Practice in October 2026.
- Correct the behaviour guide: `homeConversionFactors` is not deprecated and was present on every
  recorded fill. The deprecated fields are `gainQuoteHomeConversionFactor` and
  `lossQuoteHomeConversionFactor`.

## [1.1.0] - 2026-10-15

- Add a plain-language behaviour guide covering connection, data and execution nuances for
  callers that wrap this client.
- Document the SDK surfaces the deterministic suites and the authenticated Practice probes
  actually verify.
- Add a credential-free admission owner that callers can share across clients using the same
  egress scope. It shares the 120 REST requests/s rolling admission window, cooldown, exit
  reserve, 20 active stream leases, and two connector starts/s while keeping account mutation
  fences per client and its clones.
- Update the pinned rustls lockfile to 0.23.46 for RUSTSEC-2026-0349 (unauthenticated
  ServerHello key-share prediction can downgrade later resumed connections to classical key
  exchange). Lockfile-only: the published crate never pins transitive versions, so consumers
  resolve the fixed rustls through their own lockfiles.

[6.0.0]: https://github.com/SharurTrading/oanda-rs/compare/v5.0.0...v6.0.0
[5.0.0]: https://github.com/SharurTrading/oanda-rs/compare/v4.1.0...v5.0.0
[4.1.0]: https://github.com/SharurTrading/oanda-rs/compare/v4.0.0...v4.1.0
[4.0.0]: https://github.com/SharurTrading/oanda-rs/compare/v3.0.0...v4.0.0
[3.0.0]: https://github.com/SharurTrading/oanda-rs/compare/v2.0.0...v3.0.0
