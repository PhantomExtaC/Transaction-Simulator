# STYX PROTOCOL — Canonical Schema Specification

**Status:** Draft v1 (Phase 2 — `P2.1`)
**Scope:** Single source of truth for `styx-core` (`P2.2`), Lean 4 formalization (`P2.3`, `P13`), `styx-data` adapters (`P3`), `styx-generator` (`P5`–`P6`), `styx-fraud` (`P10`), and `styx-validation` (`P7`–`P8`).

---

## 1. Design Principles

1. **Dataset Independence (Rule 1):** No IBM AML column names, currency lists, or payment-format enums are hardcoded in `styx-core`. Currencies and payment formats are table/registry-driven from adapter configs.
2. **Compile-Time Feature / Truth Separation (D05):** Model-visible features (`Transaction`) and research ground truth (`TransactionTruth`) are distinct Rust types in separate modules, exported to separate files and streams. No truth field may ever appear in `Transaction`.
3. **Exact Integer Money (D06):** Monetary amounts are signed 64-bit integer minor units (`i64`) paired with a registered `CurrencyCode` and per-currency decimal exponent. Floating-point money is forbidden.
4. **Two-Leg Transactions (D07):** Every transaction records both `amount_sent` and `amount_received` with independent currencies to represent cross-currency payments and fees accurately.
5. **Opaque Synthetic IDs (D11, D14):** All entity IDs are simulation-scoped synthetic newtypes whose display formats carry zero information about fraud status, account origin (`existing` vs `fresh`), or creation order class.

---

## 2. Primitive & Value Types

### 2.1 Identifier Newtypes

| Type | Underlying | Valid Range | Display Format | Scope | Notes |
|---|---|---|---|---|---|
| `TransactionId` | `u64` | `>= 1` | `TX-{:012}` | Simulation | Strictly monotone within a simulation; carries no fraud/origin signal. |
| `AccountId` | `u64` | `>= 1` | `ACC-{:08}` | Simulation | Minted via `IdMint` RNG domain; never stores raw source account strings. |
| `BankId` | `u32` | `>= 1` | `BNK-{:06}` | Simulation | Synthetic; private source-bank map exists only during profiling, never exported. |
| `ScenarioId` | `u64` | `>= 1` | `SCN-{:06}` | Simulation | **Truth-only.** Never referenced in `Transaction`. |

### 2.2 Currency & Money

- **`CurrencyCode`:** Non-empty ASCII uppercase code (1–12 chars, e.g., `"USD"`, `"EUR"`, `"JPY"`, `"BTC"`), validated against the active `CurrencyTable`.
- **`Currency`:**
  - `code: CurrencyCode`
  - `exponent: u8` — number of decimal places in minor units (`0 <= exponent <= 8`; e.g., `JPY = 0`, `USD = 2`, `BTC = 8`).
- **`Money`:**
  - `minor_units: i64` — integer minor units (e.g., `$12.34` with `exponent = 2` is `1234`).
  - `currency: CurrencyCode`
- **Overflow & Sign Policy:**
  - All arithmetic (`checked_add`, `checked_sub`, `checked_mul`) must be overflow-checked and return `Err(MoneyError::Overflow)` on overflow—never wrap, saturate, or clamp.
  - Transaction leg amounts must satisfy `minor_units >= 0` (`INV-T3`). Negative amounts are rejected at construction and adapter ingestion. Zero-amount rows (`minor_units == 0`) are permitted at the schema level and tracked via the profiler's zero-inflation diagnostic.
  - Adapters parse decimal strings directly into `i64` minor units without passing through `f64`.

### 2.3 Timestamp Semantics (`SimTimestamp`)

- **Representation:** `epoch_secs: i64` representing **naive UTC simulated time** (seconds since `1970-01-01T00:00:00Z`), paired at the simulation/dataset metadata level with `TimeResolution` (`Minute = 60s`, `Second = 1s`).
- **Avoiding Fabricated Precision:** When a dataset or simulation operates at `TimeResolution::Minute` (e.g., IBM AML HI-Small), `SimTimestamp` enforces `epoch_secs % 60 == 0` (`INV-T2`). The generator and adapters must never fabricate sub-minute seconds when the source resolution is minute-level.
- **Allowed Range:** `0 <= epoch_secs <= 4_102_444_800` (`1970-01-01T00:00:00Z` through `2100-01-01T00:00:00Z` inclusive).

### 2.4 Payment Format (`PaymentFormat`)

- **Representation:** Data-driven validated canonical code (`PaymentFormat(String)` — non-empty, trimmed, 1–64 UTF-8 chars, normalized by the adapter config).
- **Dataset Independence:** `styx-core` does **not** hardcode IBM payment formats (`Cheque`, `ACH`, `Wire`, etc.) as an enum. Valid formats for a given dataset/simulation are registered in a `PaymentFormatTable` loaded from the adapter or profile.

### 2.5 Dataset-Specific Extensions (`ExtensionMap`)

- **Representation:** `BTreeMap<String, ExtensionValue>` where `ExtensionValue` is `String(String) | Int(i64) | Bool(bool)`.
- **Contract:** Optional on `Transaction`. Preserved for adapter pass-through or domain-specific metadata, but **never read by the core generator** (`styx-generator`) and **never permitted to carry ground-truth or label fields**.

---

## 3. Canonical Record Kinds

### 3.1 `Transaction` (Model-Visible Features Only)

Lives in `styx_core::transaction`. Exported to `transactions.parquet` and `/simulations/{id}/stream/transactions`.

| Field | Type | Nullability | Source Mapping Rule | Invariants |
|---|---|---|---|---|
| `transaction_id` | `TransactionId` | Required | Assigned monotonically (`1..=N`) by adapter or generator | `INV-T1`, `INV-S1`, `INV-S2` |
| `timestamp` | `SimTimestamp` | Required | Parsed from source timestamp (naive UTC) or sampled by event-time clock | `INV-T2`, `INV-S3` |
| `source_bank` | `BankId` | Required | Mapped from source bank column via private bank table (synthetic at gen) | `INV-T6`, `INV-S4` |
| `source_account` | `AccountId` | Required | Mapped from 1st account column (by position) via synthetic account registry | `INV-T7`, `INV-S4` |
| `destination_bank` | `BankId` | Required | Mapped from destination bank column via private bank table | `INV-T6`, `INV-S4` |
| `destination_account` | `AccountId` | Required | Mapped from 2nd account column (by position) via synthetic account registry | `INV-T7`, `INV-S4` |
| `amount_sent` | `Money` | Required | Decimal string + payment currency -> `(minor_units, CurrencyCode)` | `INV-T3`, `INV-T4` |
| `amount_received` | `Money` | Required | Decimal string + receiving currency -> `(minor_units, CurrencyCode)` | `INV-T3`, `INV-T4` |
| `payment_format` | `PaymentFormat` | Required | Normalized via adapter categorical table | `INV-T5` |
| `extensions` | `Option<ExtensionMap>` | Optional | Extra non-label source columns if configured; `None` by default | `INV-T8` |

*Note on two-leg same-currency amounts:* When `amount_sent.currency == amount_received.currency`, `amount_sent.minor_units` and `amount_received.minor_units` are **not** forced equal by a hard invariant (to accommodate wire/rail fees). The empirical equality rate is measured in Phase 4 profiling.

### 3.2 `TransactionTruth` (Research-Only Ground Truth & Provenance)

Lives in `styx_core::truth` (separate module). Exported to `truth.parquet` and `/simulations/{id}/research/stream` (disabled by default).

| Field | Type | Nullability | Source Mapping Rule | Invariants |
|---|---|---|---|---|
| `transaction_id` | `TransactionId` | Required | Foreign key matching `Transaction.transaction_id` 1:1 | `INV-S5` |
| `is_fraud` | `bool` | Required | Source label (`Is Laundering == 1`) or `true` for injected fraud | `INV-F*` (Phase 10) |
| `generation_source` | `GenerationSource` (`Normal \| Injected \| WarmUp`) | Required | Set by generator (`Normal`/`WarmUp`) or fraud engine (`Injected`) | `INV-F*` |
| `typology_id` | `Option<String>` | Optional | `Some(id)` iff `generation_source == Injected` | `INV-F*` |
| `scenario_id` | `Option<ScenarioId>` | Optional | `Some(id)` iff `generation_source == Injected` | `INV-F*` |
| `parent_scenario_ref` | `Option<ScenarioId>` | Optional | Present only for nested/sub-scenarios | `INV-F*` |
| `injection_timestamp` | `Option<SimTimestamp>` | Optional | Simulated time when scenario was triggered | `INV-F*` |
| `injection_mode` | `Option<String>` | Optional | Active scheduler mode (`random`, `scheduled`, `burst`, etc.) | `INV-F*` |
| `rng_reference` | `Option<RngReference>` | Optional | `(domain, substream_id, counter_start, counter_len)` for exact replay | `INV-M*` |
| `kb_version` | `Option<String>` | Optional | Pinned KB SemVer + hash (`None` / `"none"` before Phase 9) | `INV-M*` |
| `annotations` | `Option<BTreeMap<String, String>>` | Optional | Role within scenario (e.g., `"originator"`, `"mule_hop_2"`) | — |

### 3.3 `Account`

Lives in `styx_core::account`. Stored in the synthetic account registry (`styx-generator`).

| Field | Type | Nullability | Source Mapping Rule | Invariants |
|---|---|---|---|---|
| `account_id` | `AccountId` | Required | Minted via `IdMint` domain | `INV-A1` |
| `home_bank` | `BankId` | Required | Sampled from bank distribution (`Behaviour` domain) | `INV-A2` |
| `activity_class` | `u8` | Required | Quantile bin index assigned from profile | `INV-A3` |
| `preferred_format` | `PaymentFormat` | Required | Sampled from profile conditional on `activity_class` | `INV-A4` |
| `preferred_currency` | `CurrencyCode` | Required | Sampled from profile conditional on `preferred_format` / `home_bank` | `INV-A5` |
| `activity_rate` | `f64` | Required | Non-negative finite expected transactions per simulated day (`>= 0.0`) | `INV-A6` |
| `tx_out_count` | `u64` | Required | Running count of outgoing transactions (starts at `0`) | `INV-A7` |
| `tx_in_count` | `u64` | Required | Running count of incoming transactions (starts at `0`) | `INV-A7` |
| `first_seen` | `Option<SimTimestamp>` | Optional | `None` until first transaction; updated monotonically | `INV-A8` |
| `last_seen` | `Option<SimTimestamp>` | Optional | `None` until first transaction; `first_seen <= last_seen` | `INV-A8` |

### 3.4 `Bank`

Lives in `styx_core::account`.

| Field | Type | Nullability | Source Mapping Rule | Invariants |
|---|---|---|---|---|
| `bank_id` | `BankId` | Required | Minted synthetically (`>= 1`); never exposes raw source bank ID | `INV-A2` |
| `account_count` | `u64` | Required | Count of registered accounts whose `home_bank == bank_id` | — |

---

## 4. Attribute Classification

- **Required:** Core fields present on every valid record (`Transaction` fields 1–9, `Account` fields 1–8).
- **Optional:** Nullable fields (`Transaction.extensions`, `Account.first_seen`/`last_seen`, `TransactionTruth` scenario fields when `is_fraud == false`).
- **Dataset-Specific:** Stored exclusively in `Transaction.extensions` (`BTreeMap<String, ExtensionValue>`). Ignored by `styx-generator`.
- **Derived (Never Stored as Source of Truth):**
  - `is_same_bank`: `source_bank == destination_bank`
  - `is_self_transfer`: `source_account == destination_account`
  - `fx_ratio`: computed on demand during analysis from `amount_received` / `amount_sent` (accounting for currency exponents).

---

## 5. Self-Transfers and Same-Bank Transfers

- **Same-bank transfers (`source_bank == destination_bank`):** **Explicitly allowed.** Intra-bank transfers are standard financial activity.
- **Self-transfers (`source_account == destination_account`):** **Explicitly allowed.** Real payment systems and IBM AML include self-transfers (e.g., reinvestment, internal account sweeps). Their empirical rate is measured in Phase 4 (`self-loop rate`) and reproduced by the generator rather than banned by the schema.

---

## 6. Formal Invariants (Machine-Checkable, Lean-Ready)

Every invariant below is a decidable predicate over finite values, designed to be implemented 1:1 in `styx-core` (`P2.2`) and formalized in Lean 4 (`P2.3`, `P13`).

### 6.1 Transaction Invariants (`INV-T`)

- **`INV-T1` (Valid Transaction ID):** `tx.transaction_id.0 >= 1`.
- **`INV-T2` (Valid Timestamp & Resolution Alignment):** `0 <= tx.timestamp.epoch_secs <= 4_102_444_800` AND `tx.timestamp.epoch_secs % resolution.seconds() == 0`.
- **`INV-T3` (Non-Negative Leg Amounts):** `tx.amount_sent.minor_units >= 0` AND `tx.amount_received.minor_units >= 0`.
- **`INV-T4` (Registered Currencies):** `currency_table.contains(tx.amount_sent.currency)` AND `currency_table.contains(tx.amount_received.currency)`.
- **`INV-T5` (Registered Payment Format):** `format_table.contains(tx.payment_format)`.
- **`INV-T6` (Resolvable Banks):** `registry.has_bank(tx.source_bank)` AND `registry.has_bank(tx.destination_bank)`.
- **`INV-T7` (Resolvable Accounts):** `registry.has_account(tx.source_account)` AND `registry.has_account(tx.destination_account)`.
- **`INV-T8` (No Reserved Truth Keys in Extensions):** If `tx.extensions` is `Some(map)`, no key in `map` matches a reserved truth key (`is_fraud`, `is_laundering`, `typology_id`, `scenario_id`, `generation_source`).

### 6.2 Account Invariants (`INV-A`)

- **`INV-A1` (Valid Account ID):** `acc.account_id.0 >= 1`.
- **`INV-A2` (Resolvable Home Bank):** `acc.home_bank.0 >= 1` AND `registry.has_bank(acc.home_bank)`.
- **`INV-A3` (Valid Activity Class):** `acc.activity_class < num_activity_classes` (where `num_activity_classes >= 1`).
- **`INV-A4` (Registered Preferred Format):** `format_table.contains(acc.preferred_format)`.
- **`INV-A5` (Registered Preferred Currency):** `currency_table.contains(acc.preferred_currency)`.
- **`INV-A6` (Valid Activity Rate):** `acc.activity_rate.is_finite()` AND `acc.activity_rate >= 0.0`.
- **`INV-A7` (Consistent Sighting Bounds):** `(acc.tx_out_count + acc.tx_in_count == 0) => (acc.first_seen.is_none() && acc.last_seen.is_none())` AND `(acc.tx_out_count + acc.tx_in_count > 0) => (acc.first_seen.is_some() && acc.last_seen.is_some())`.
- **`INV-A8` (Monotone Sighting Order):** If `acc.first_seen == Some(f)` and `acc.last_seen == Some(l)`, then `f.epoch_secs <= l.epoch_secs`.

### 6.3 Stream & Dataset Invariants (`INV-S`)

Let `S = [tx_0, tx_1, ..., tx_{n-1}]` be an emitted transaction stream within a single simulation scope:

- **`INV-S1` (Unique Transaction IDs):** For all `0 <= i < j < n`, `S[i].transaction_id != S[j].transaction_id`.
- **`INV-S2` (Strictly Monotone IDs):** For all `0 <= i < n - 1`, `S[i].transaction_id < S[i + 1].transaction_id`.
- **`INV-S3` (Non-Decreasing Event-Time Order):** For all `0 <= i < n - 1`, `S[i].timestamp.epoch_secs <= S[i + 1].timestamp.epoch_secs`.
- **`INV-S4` (Referential Integrity):** Every `tx` in `S` satisfies `INV-T1` through `INV-T8` against the simulation's `RegistryView`, `CurrencyTable`, and `PaymentFormatTable`.
- **`INV-S5` (1:1 Feature–Truth Alignment):** When a truth stream `T` is exported alongside `S`, `T.len() == S.len()` and for all `0 <= i < n`, `T[i].transaction_id == S[i].transaction_id`.

---

## 7. What Is Deliberately NOT in the Schema

To prevent target leakage, ID leakage, and reproducibility drift, the following are **explicitly excluded** from `Transaction` (and where noted, from the entire canonical schema):

1. **Fraud / laundering labels** (`is_fraud`, `Is Laundering`) — live exclusively in `TransactionTruth`.
2. **Scenario or typology metadata** (`scenario_id`, `typology_id`, `role`, `injection_mode`) — live exclusively in `TransactionTruth`.
3. **Raw source account or bank identifiers** (e.g., IBM `8000ECA90` or bank codes) — never stored in `Account`, `Bank`, or exported files (D14).
4. **Floating-point monetary amounts** — forbidden everywhere in `styx-core` (D06).
5. **Wall-clock generation timestamps** — never placed in `Transaction`; only simulated event-time `SimTimestamp` is used (D15).
6. **Derived fields stored as authoritative columns** (`fx_ratio`, `is_same_bank`, `is_self_transfer`) — computed on read to avoid inconsistency.