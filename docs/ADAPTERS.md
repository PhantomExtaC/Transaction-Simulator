# STYX PROTOCOL — Dataset Adapter System Specification

**Status:** Draft v1 (Phase 3 — `P3.1`)
**Scope:** Architecture, TOML mapping contract, validation rules, and streaming ingestion design for `styx-data` (`P3.2`).

---

## 1. Architecture Overview

Per **Rule 1 (Dataset Independence)**, the adapter engine in `styx-data` contains **zero** hardcoded dataset column names, currency tables, or payment-format lists. All dataset-specific knowledge lives exclusively in a TOML mapping file (e.g., `configs/adapters/ibm_aml_hi_small.toml`).

```text
Raw CSV + Adapter TOML Config
        │
        ▼
┌─────────────────────────────────────────┐
│  styx-data Generic Streaming Engine     │
│  1. Header & Schema Pre-Validation      │
│  2. Streaming Row Parse & Exact Money   │
│  3. Strict Validation (Zero Coercion)   │
└───────┬─────────────┬─────────────┬─────┘
        │             │             │
        ▼             ▼             ▼
transactions.parquet  labels.parquet  dataset_meta.json
(model features)      (ground truth)  + rejection_report.json


transactions.parquet: Canonical model-visible Transaction records only (no label column, per D05).

labels.parquet: Source ground-truth labels (source_row_index: u64, is_fraud: bool), stored separately and never joined into model features.

dataset_meta.json: Raw file SHA-256, adapter config canonical hash, column headers, total/accepted/rejected row counts, and active TimeResolution.

rejection_report.json: Exact counts per rejection reason plus up to 5 sample 1-based raw row numbers per reason.

---

## 2. TOML Adapter Mapping Schema (configs/adapters/<name>.toml)

All config structs use #[serde(deny_unknown_fields)] and are canonically hashed per docs/CONVENTIONS.md.

[dataset]
name = "ibm_aml_hi_small"
delimiter = ","
has_header = true
time_resolution = "minute"           # "minute" | "second"
timestamp_format = "%Y/%m/%d %H:%M"  # chrono/time format string
timezone_policy = "naive_utc"        # treated as simulated UTC

# Columns declared by BOTH name and 0-based position to disambiguate
# duplicate headers (e.g., IBM's two "Account" columns).
[[columns]]
source_name = "Timestamp"
source_index = 0
target_field = "timestamp"
conversion = "timestamp"
missing_policy = "reject"            # "reject" | "default" | "drop_row"

[[columns]]
source_name = "From Bank"
source_index = 1
target_field = "source_bank"
conversion = "bank_id"
missing_policy = "reject"

[[columns]]
source_name = "Account"
source_index = 2
target_field = "source_account"
conversion = "account_id"
missing_policy = "reject"

# ... (remaining columns follow the same structure)

[label]
source_name = "Is Laundering"
source_index = 10
positive_values = ["1"]
negative_values = ["0"]
missing_policy = "reject"

# Currency display name -> canonical CurrencyCode + decimal exponent (0..=8)
[currencies]
"US Dollar"     = { code = "USD", exponent = 2 }
"Euro"          = { code = "EUR", exponent = 2 }
"Yen"           = { code = "JPY", exponent = 0 }
"Bitcoin"       = { code = "BTC", exponent = 8 }
# ... (all dataset currencies declared here; unknown names are rejected)

# Source payment format -> canonical PaymentFormat string
[payment_formats]
"Cheque"       = "Cheque"
"Credit Card"  = "Credit Card"
"ACH"          = "ACH"
"Wire"         = "Wire"
"Cash"         = "Cash"
"Reinvestment" = "Reinvestment"
"Bitcoin"      = "Bitcoin"

# Optional non-label pass-through columns (INV-T8 reserved keys are forbidden)
[extensions]
# extra_col = { source_index = 11, value_type = "string" }

# Optional companion files
[companion]
accounts_file = "HI-Small_Accounts.csv"   # optional; ignored if absent
patterns_file = "HI-Small_Patterns.txt"   # optional; calibration only (D08)

## 3. Schema Inspection Command (styx adapt inspect) 
styx adapt inspect <csv_path> [--sample-rows 1000]Reads the header row (recording exact 0-based indices and flagging any duplicate header names).Streams the first N data rows (default 1,000) without loading the full file.For each column index, detects:Null/empty countCandidate type (integer, decimal, timestamp, categorical, identifier)Distinct value count (up to a cap, printing sample values for low-cardinality categoricals)Prints a starter TOML adapter skeleton to stdout with source_name and source_index pre-filled and # TODO markers for target_field, [currencies], and [payment_formats].

## 4. Strict Validation & Rejection Reporting

4.1 Header & Schema Pre-Check (Fail-Fast)
Before streaming row 1, the engine validates the CSV header against the TOML config and collects all schema errors at once:
MissingColumn: configured source_name not found at source_index.
DuplicateUnindexedHeader: duplicate header name present without explicit source_index.
IndexOutOfBounds: source_index >= header.len().
MissingRequiredTarget: any required canonical field (transaction_id is generated; the other 8 required Transaction fields must be mapped).
ReservedExtensionKey: an [extensions] target collides with INV-T8 reserved truth keys.If any schema error exists, ingestion aborts immediately with a non-zero exit code and prints every error.

4.2 Row-Level Validation (Zero Silent Coercions)
Every data row is parsed strictly. No value is silently rounded, clamped, defaulted (unless missing_policy = "default" is explicitly configured for that field), or coerced.

Typed rejection reasons:
ColumnCountMismatch
MissingRequiredField
InvalidTimestamp (parse failure, out of [0, 4_102_444_800], or misaligned to time_resolution)
NegativeAmount (minor_units < 0)
OverflowAmount (i64 overflow)
DecimalPrecisionExceeded (fractional digits > currency exponent)
InvalidDecimalSyntax (non-numeric characters, multiple ., scientific notation)
UnknownCurrency
UnknownPaymentFormat
InvalidLabel (value not in positive_values or negative_values)

Reconciliation Invariant:$$\text{accepted\_rows} + \sum_{r} \text{rejected\_rows}[r] = \text{total\_raw\_data\_rows}$$

## 5. Exact Decimal-to-Minor-Units Conversion (D06)
Monetary amounts are never parsed through f64. Conversion from raw decimal string s with currency exponent e (0 <= e <= 8) proceeds as:
Trim whitespace; if empty, apply missing_policy.
If s starts with '-', reject with NegativeAmount. Reject '+' or scientific notation (e/E) with InvalidDecimalSyntax.S
plit on '.':
    More than one '.' → InvalidDecimalSyntax.
    Integer part int_str, optional fractional part frac_str (empty if no '.').
    Verify all bytes in int_str and frac_str are ASCII digits (0..=9).
Check fractional precision:
    If frac_str.len() > e: reject with DecimalPrecisionExceeded (never silently round).
    Otherwise, right-pad frac_str with '0' to length e.
Compute integer minor units using checked arithmetic:
    scale = 10_i64.checked_pow(e as u32)
    major = int_str.parse::<i64>() (overflow → OverflowAmount)
    minor = frac_padded.parse::<i64>() (if e > 0, else 0)
    result = major.checked_mul(scale)?.checked_add(minor)? (overflow → OverflowAmount).

## 6. Streaming Ingestion Design & Engine Recommendation
Comparison: csv + arrow/parquet vs. polars

Criterion,csv + arrow + parquet (Recommended),polars (Rust)
Memory on 5M rows,"Bounded O(batch_size) (~65,536 rows/batch; peak < 200 MB)","Low in lazy streaming mode, but higher baseline footprint"
Zero silent coercion,Full row-level control; exact string → i64 minor units,Schema inference and float defaults work against strict decimal rejection
Duplicate headers,Trivial positional indexing (record.get(idx)),"Auto-renames duplicates (Account_duplicated_0), coupling to Polars naming"
Determinism,Single-pass sequential read + deterministic BTreeMap ID interning,Parallel CSV chunking requires extra care for deterministic row numbering
Dependency weight,"Moderate, modular Apache Arrow crates (Apache-2.0)",Very heavy compile times and large transitive dependency tree

Recommendation: Use csv + arrow + parquet in styx-data for bounded-memory streaming ingestion, exact i64 decimal parsing, and precise per-row rejection reporting. Retain Python polars for P3.3 independent cross-checks.

Deterministic Synthetic ID Interning (D14)
During ingestion, raw source bank and account strings are interned into sequential BankId(1..) and AccountId(1..) in first-seen row order using an in-memory map. Raw strings are never written to transactions.parquet or labels.parquet.

## 7. Companion Files Handling
HI-Small_Accounts.csv (Optional):

If present and configured under [companion], parsed into data/processed/accounts_meta.parquet (using the same synthetic AccountId/BankId mapping) for optional Phase 4 account-attribute enrichment.

Absence of this file is non-fatal; core transaction ingestion does not depend on it.

HI-Small_Patterns.txt (Optional — Calibration Only, D08):

IBM's patterns file groups laundering transactions into BEGIN LAUNDERING ATTEMPT - <TYPOLOGY> ... END LAUNDERING ATTEMPT blocks.

Parsed by a dedicated block parser into data/processed/patterns_calibration.json recording typology family, transaction count, duration, and leg amounts.

Used exclusively in Phase 4 (laundering profile) and Phase 9 (typology template calibration). Never joined into transactions.parquet.

## 8. IBM AML HI-Small Column Mapping Table (Cross-Checked with Appendix B)
(Exact 0-based indices and currency/format inventories to be verified against the downloaded file in V4 / P3.3.)

Pos,IBM Column Header,Canonical Field,Conversion Rule,Failure Modes
0,Timestamp,Transaction.timestamp,"Parse %Y/%m/%d %H:%M as naive UTC epoch seconds; check [0, 4_102_444_800] and % 60 == 0","MissingRequiredField, InvalidTimestamp"
1,From Bank,Transaction.source_bank,Trim non-empty string → deterministic synthetic BankId(>= 1),MissingRequiredField
2,Account (1st),Transaction.source_account,Positional index 2; trim non-empty string → synthetic AccountId(>= 1),MissingRequiredField
3,To Bank,Transaction.destination_bank,Trim non-empty string → deterministic synthetic BankId(>= 1),MissingRequiredField
4,Account (2nd),Transaction.destination_account,Positional index 4; trim non-empty string → synthetic AccountId(>= 1),MissingRequiredField
5,Amount Received,Transaction.amount_received.minor_units,Exact decimal string → i64 minor units using Receiving Currency exponent (Section 5),"MissingRequiredField, NegativeAmount, OverflowAmount, DecimalPrecisionExceeded, InvalidDecimalSyntax"
6,Receiving Currency,Transaction.amount_received.currency,Lookup in [currencies] table → CurrencyCode + exponent,"MissingRequiredField, UnknownCurrency"
7,Amount Paid,Transaction.amount_sent.minor_units,Exact decimal string → i64 minor units using Payment Currency exponent (Section 5),"MissingRequiredField, NegativeAmount, OverflowAmount, DecimalPrecisionExceeded, InvalidDecimalSyntax"
8,Payment Currency,Transaction.amount_sent.currency,Lookup in [currencies] table → CurrencyCode + exponent,"MissingRequiredField, UnknownCurrency"
9,Payment Format,Transaction.payment_format,Lookup in [payment_formats] normalization table → PaymentFormat,"MissingRequiredField, UnknownPaymentFormat"
10,Is Laundering,labels.parquet (is_fraud),"Map ""1"" → true, ""0"" → false; never written to transactions.parquet","MissingRequiredField, InvalidLabel"

