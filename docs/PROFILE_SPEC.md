### Implementation: `docs/PROFILE_SPEC.md`

Create `docs/PROFILE_SPEC.md` with the specification below. It incorporates all three downloaded files (`HI-Small_Trans.csv`, `HI-Small_accounts.csv`, and `HI-Small_patterns.txt`) while keeping the core profiler dataset-independent (treating the accounts and patterns companion files as optional enrichment/calibration inputs).

```markdown
# STYX PROTOCOL — Statistical Profile Specification

**Status:** Draft v1 (Phase 4 — `P4.1`)
**Scope:** Exact statistical definitions, storage schemas, determinism rules, and downstream consumption contract for the Rust profiler (`styx-data`, `P4.2`) and independent Python cross-check (`python/analysis/01_profile_crosscheck.py`, `P4.3`, D21).

---

## 1. Population Split & Artifact Layout (D08, D19)

Per **D08**, the normal baseline and laundering calibration profiles are strictly separated so the normal population generator never learns from laundering transactions.

```text
output/profiles/<dataset_name>/
  normal/
    profile.json                     # Deterministic normal baseline (scalars, grids, small tables, sidecar hashes)
    profile_run_meta.json            # Non-deterministic wall-clock run metadata (computation_timestamp, host, elapsed_ms)
    account_summary.parquet          # Per-account statistics & activity class
    temporal_series.parquet          # Hourly and daily transaction counts & volume series
    bank_transitions.parquet         # Sparse directed bank-to-bank counts & probabilities
    degree_distributions.parquet     # Transaction & unique-counterparty in/out degree histograms
    pair_multiplicity.parquet        # Histogram of #transactions per directed (u, v) account pair
    wcc_sizes.parquet                # Weakly connected component (WCC) size frequency table
  laundering/
    laundering_profile.json          # Isolated laundering & patterns calibration artifact (D08)
    laundering_run_meta.json         # Non-deterministic run metadata

```

* **Normal population (`normal/`):** Computed strictly over rows in `data/processed/transactions.parquet` joined 1:1 with `data/processed/labels.parquet` where `is_fraud == false` (5,073,168 rows in IBM HI-Small).
* **Laundering calibration (`laundering/`):** Computed strictly over `is_fraud == true` rows (5,177 rows in IBM HI-Small) plus the optional patterns companion file (`HI-Small_patterns.txt`).
* **Companion accounts enrichment (optional):** When an accounts companion file (`HI-Small_accounts.csv`) is present and configured, the profiler computes optional entity-level summaries (Section 6.4) without breaking dataset independence when absent. Raw bank/account/entity name strings are **never** written into any profile artifact (D14).

---

## 2. Artifact Header, Provenance & Byte-Identity Split

To guarantee strict byte-identical determinism across repeated runs (`sha256sum profile.json`), wall-clock execution metadata lives in `profile_run_meta.json` rather than inside `profile.json`.

### 2.1 `profile.json` Header (`header` object)

| Field | Type | Description |
| --- | --- | --- |
| `profile_schema_version` | `string` | SemVer of this specification (`"1.0.0"`). |
| `profiler_version` | `string` | `BuildInfo::current().generator_version()` (`CARGO_PKG_VERSION`). |
| `git_commit` | `string` | `BuildInfo::current().git_commit()`. |
| `dataset_name` | `string` | Logical dataset name from `dataset_meta.json`. |
| `raw_file_sha256` | `string` | SHA-256 of raw transactions CSV (copied from `dataset_meta.json`). |
| `adapter_config_hash` | `string` | Canonical SHA-256 of adapter TOML config. |
| `profile_config_hash` | `string` | Canonical SHA-256 of `configs/profile.toml`. |
| `companion_accounts_sha256` | `Option<string>` | SHA-256 of `HI-Small_accounts.csv` if used; `null` otherwise. |
| `normal_row_count` | `u64` | Count of `is_fraud == false` rows profiled. |
| `laundering_row_count` | `u64` | Count of `is_fraud == true` rows excluded from normal profile. |
| `time_resolution` | `string` | `"Minute"` or `"Second"`. |
| `subsampling_seed` | `u64` | Seed for any optional subsampled statistic (recorded even if disabled). |
| `sidecar_hashes` | `BTreeMap<String, String>` | Map of Parquet sidecar filename -> lowercase hex SHA-256. |
| `profile_content_hash` | `string` | Canonical SHA-256 of the `profile.json` body excluding this field. |

### 2.2 `profile_run_meta.json`

| Field | Type | Description |
| --- | --- | --- |
| `computation_timestamp_utc` | `string` | RFC-3339 UTC timestamp when profiling completed. |
| `elapsed_ms` | `u64` | Wall-clock duration in milliseconds. |
| `thread_count` | `usize` | Worker thread count used during execution. |

---

## 3. Numeric Statistics (Amounts & Two-Leg FX)

### 3.1 Stratification & Fallback Hierarchy

Computed separately for both legs (`amount_sent` and `amount_received`) across three deterministic hierarchy levels:

1. **Primary stratum:** `(currency_code, payment_format)`
2. **Currency fallback:** `currency_code` (used by `styx-generator` when a primary stratum has `positive_count < min_stratum_size`, default `30`)
3. **Global major-unit summary:** all rows combined (diagnostic only; never used to sample currency amounts directly)

### 3.2 Log-Space Transform & Zero-Inflation

For a currency with registered exponent $e \in \{0, \dots, 8\}$ and integer `minor_units` $m \ge 0$:

* Zero-amount rows ($m = 0$) are counted separately:
* `total_count` $= N$
* `zero_count` $= N_0 = |\{i : m_i = 0\}|$
* `zero_rate` $= N_0 / N$
* `zero_inflation_flag` $= (N_0 > 0)$


* Strictly positive rows ($m > 0$, count $n = N - N_0$) are converted to major units $x_i = m_i / 10^e$ and transformed to natural log space:

$$y_i = \ln(x_i) = \ln(m_i) - e \ln(10)$$



### 3.3 Exact Moment Definitions (Computed on $\{y_1, \dots, y_n\}$)

Let $\bar{y} = \frac{1}{n}\sum_{i=1}^n y_i$ and $M_r = \sum_{i=1}^n (y_i - \bar{y})^r$ (computed via two-pass compensated summation in ascending sorted order for thread-count invariance).

| Statistic | Formula | Edge-Case Policy |
| --- | --- | --- |
| `positive_count` | $n$ | `0` if all amounts are zero |
| `min_minor`, `max_minor` | $\min_i m_i$, $\max_i m_i$ (`i64`) | `null` if $N = 0$ |
| `log_min`, `log_max` | $\min_i y_i$, $\max_i y_i$ | `null` if $n = 0$ |
| `log_mean` | $\bar{y}$ | `null` if $n = 0$ |
| `log_variance` | $s^2 = \frac{1}{n - 1} M_2$ (unbiased sample variance, `ddof = 1`) | `null` if $n < 2$ |
| `log_std` | $s = \sqrt{s^2}$ | `null` if $n < 2$ |
| `log_median` | 50th percentile (Section 3.4) | `null` if $n = 0$ |
| `log_skew` | Adjusted Fisher–Pearson $G_1 = \frac{\sqrt{n(n-1)}}{n-2} \cdot \frac{M_3 / n}{(M_2 / n)^{3/2}}$ | `null` if $n < 3$ or $M_2 = 0$ |
| `log_kurtosis` | Excess sample kurtosis $G_2 = \frac{n-1}{(n-2)(n-3)} \left[(n+1)\left(\frac{M_4/n}{(M_2/n)^2} - 3\right) + 6\right]$ | `null` if $n < 4$ or $M_2 = 0$ |

*(Note: $G_1$ and $G_2$ match `scipy.stats.skew(..., bias=False)` and `scipy.stats.kurtosis(..., fisher=True, bias=False)` exactly.)*

### 3.4 Fixed Quantile Grid (Exact Linear Interpolation)

Computed on sorted positive log-amounts $y_{(0)} \le y_{(1)} \le \dots \le y_{(n-1)}$ at the fixed 13-point percentage grid:


$$P = [0.0,\; 0.1,\; 1.0,\; 5.0,\; 10.0,\; 25.0,\; 50.0,\; 75.0,\; 90.0,\; 95.0,\; 99.0,\; 99.9,\; 100.0]$$

Interpolation rule (**R Type 7 / NumPy `method="linear"**`): for probability $p = P_j / 100 \in [0, 1]$:


$$h = p \cdot (n - 1), \qquad \ell = \lfloor h \rfloor, \qquad u = \lceil h \rceil, \qquad q(p) = y_{(\ell)} + (h - \ell)\cdot(y_{(u)} - y_{(\ell)})$$

### 3.5 Tail Diagnostics (Hill Estimator)

For each stratum with $n \ge 50$, let $k = \min(\max(20, \lfloor 0.01 \cdot n \rfloor), n - 1)$ be the number of upper order statistics (using the largest $k+1$ sorted log values $y_{(n-1)} \ge \dots \ge y_{(n-k-1)}$):


$$\hat{\gamma}_k = \frac{1}{k} \sum_{j=0}^{k-1} \left(y_{(n-1-j)} - y_{(n-1-k)}\right), \qquad \hat{\alpha}_k = \begin{cases} 1 / \hat{\gamma}_k & \text{if } \hat{\gamma}_k > 0 \\ \text{null} & \text{otherwise} \end{cases}$$

Both `hill_k`, `hill_alpha`, and `hill_threshold_minor` ($m_{(n-1-k)}$) are stored.

> **Statistical Caveat (Required in Reports):** The Hill estimator assumes a regularly varying (Pareto-like) upper tail and is sensitive to the choice of $k$. Log-normal or bounded synthetic distributions can produce finite $\hat{\alpha}_k$ values that drift with $k$ (the "Hill horror plot"). Treat $\hat{\alpha}_k$ strictly as a comparative heavy-tail diagnostic between reference and synthetic data, never as proof of a power-law generating process.

### 3.6 Rounding Behavior (Exact Integer Divisibility)

Computed directly on `minor_units` ($m_i$) with exponent $e$ (zero floating-point rounding error). Let $U = 10^e$ be one major unit:

| Metric | Exact Condition on `minor_units` |
| --- | --- |
| `frac_whole_unit` | $m_i \bmod U == 0$ |
| `frac_mult_10` | $m_i \bmod (10 U) == 0$ |
| `frac_mult_100` | $m_i \bmod (100 U) == 0$ |
| `frac_mult_1000` | $m_i \bmod (1000 U) == 0$ |

*(Checked via `i128` multiplication so $1000 \cdot 10^8$ never overflows `i64`.)*

### 3.7 Two-Leg Currency & FX Diagnostics

* `same_currency_rate`: fraction of normal rows where `currency_sent == currency_received`.
* `same_currency_exact_match_rate`: fraction of same-currency rows where `amount_sent.minor_units == amount_received.minor_units`.
* Per ordered pair `(currency_sent, currency_received)` with `count >= min_stratum_size` and both legs strictly positive: summary of log-rate $r_i = \ln(x_{\text{recv}, i}) - \ln(x_{\text{sent}, i})$ (`count`, `mean`, `std`, `median`, `p05`, `p95`).

---

## 4. Categorical Statistics & Sparse Smoothing Policy

### 4.1 Marginals & Rare Categories

For each categorical column (`currency_sent`, `currency_received`, `payment_format`, `source_bank`, `destination_bank`):

* Exact frequency count $c(v)$ and empirical probability $p(v) = c(v) / N$, stored in ascending key order (`BTreeMap`).
* **Rare-category list:** all categories where $p(v) < \text{rare\_prob\_threshold}$ (default `0.001`) OR $c(v) < \text{rare\_min\_count}$ (default `10`). Both thresholds are configurable in `configs/profile.toml`.

### 4.2 Conditional Probability Tables

1. **$P(\text{payment\_format} \mid \text{currency\_sent})$** — stored in `profile.json` (small dense `BTreeMap`).
2. **$P(\text{currency\_received} \mid \text{currency\_sent})$** — stored in `profile.json` (small dense `BTreeMap`).
3. **$P(\text{destination\_bank} \mid \text{source\_bank})$** — sparse representation stored in `bank_transitions.parquet` with schema:
* `source_bank: UInt32`, `destination_bank: UInt32`, `count: UInt64`, `empirical_prob: Float64` (sorted ascending by `(source_bank, destination_bank)`).
* Also record global `same_bank_rate` and per-bank `p_same_bank(b)` summary quantiles in `profile.json`.



### 4.3 Smoothing / Backoff Rule for Sparse Conditional Rows

* **Rule Selected: Empirical Bayes / Dirichlet Smoothing toward Global Marginal.**
For any conditioning state $a$ with total outgoing count $c(a)$ and target outcome $b$ with observed count $c(a, b)$ and global marginal probability $P_{\text{global}}(b)$:

$$\hat{P}(b \mid a) = \frac{c(a, b) + \alpha \cdot P_{\text{global}}(b)}{c(a) + \alpha}$$



with configurable prior strength $\alpha$ (default $\alpha = 5.0$ for banks; $\alpha = 1.0$ for low-cardinality currency/format tables).
* **Justification:** With 30,528 banks in HI-Small, Laplace (+1) smoothing adds $30{,}528$ pseudo-counts per row and destroys signal for small banks, while hard backoff creates discontinuities. Dirichlet smoothing preserves exact probability normalization ($\sum_b \hat{P}(b \mid a) = 1$), shrinks low-count banks smoothly toward $P_{\text{global}}$, and requires zero dense allocation (at sampling time, draw from the empirical row with probability $\frac{c(a)}{c(a)+\alpha}$ and from $P_{\text{global}}$ with probability $\frac{\alpha}{c(a)+\alpha}$).

---

## 5. Temporal Statistics & Resolution Limitations

### 5.1 Series & Periodic Profiles

* **`temporal_series.parquet`:**
* `granularity: Utf8` (`"hour"` or `"day"`)
* `bucket_start_epoch_secs: Int64` (UTC hour start `t - (t % 3600)` or day start `t - (t % 86400)`)
* `tx_count: UInt64`
* Sorted ascending by `(granularity, bucket_start_epoch_secs)`.


* **Hour-of-day profile (`hour_of_day`):** 24-element array (`h = (epoch_secs / 3600) % 24`, UTC `0..=23`) storing both raw counts and normalized probabilities.
* **Day-of-week profile (`day_of_week`):** 7-element array (`0 = Monday .. 6 = Sunday`, computed via `((epoch_secs / 86400) + 3) % 7` since `1970-01-01` was Thursday) storing raw counts and normalized probabilities.

### 5.2 Inter-Arrival Times & Burstiness

* **Global inter-arrivals:** Sort all normal transaction timestamps ascending $t_0 \le t_1 \le \dots \le t_{N-1}$ and compute $\Delta t_i = t_i - t_{i-1} \ge 0$ (in seconds). Report `count`, `zero_dt_rate`, `mean`, `std`, fixed quantile grid (Section 3.4, applied directly in seconds rather than log space so $\Delta t = 0$ is preserved), and burstiness.
* **Per-activity-class inter-arrivals:** For each account $a$, sort all timestamps where $a$ is the **sender** (`source_account == a`) ascending and collect its within-account inter-arrival gaps $\Delta t$. Pool these gaps by the account's assigned `activity_class` (`0..K-1`) and compute the same summary statistics per class.
* **Goh–Barabási Burstiness Index:**

$$B = \frac{\sigma_{\Delta t} - \mu_{\Delta t}}{\sigma_{\Delta t} + \mu_{\Delta t}} \in [-1, 1]$$



where $\mu_{\Delta t}$ is the sample mean and $\sigma_{\Delta t}$ is the sample standard deviation (`ddof = 1`). Returns `null` if count $< 2$ or $\sigma_{\Delta t} + \mu_{\Delta t} == 0$. ($B \to -1$: periodic; $B = 0$: Poisson; $B \to +1$: highly bursty.)
* **Per-account active span:** For each account $a$, $\text{active\_span}_a = \text{last\_seen}_a - \text{first\_seen}_a \ge 0$ (seconds, across all incoming + outgoing normal transactions). Summarize via `mean`, `std`, `zero_span_rate` (single-minute or single-tx accounts), and the 13-point quantile grid.

### 5.3 Explicit Minute-Resolution Limitations

IBM AML HI-Small has **minute-level resolution** (`epoch_secs % 60 == 0`) over ~18 days (~25,900 minutes, averaging ~196 tx/min):

1. **Global $\Delta t$ censoring:** Most consecutive global transactions share the exact same minute ($\Delta t = 0\text{s}$), making sub-minute arrival dynamics unobservable.
2. **Intra-minute ordering ambiguity:** Transactions within the same minute have arbitrary relative order in the raw CSV; no sub-minute causality can be inferred.
3. **Downstream consequence:** Phase 5 global temporal modeling uses the hourly/minute rate curve (`temporal_series` + `hour_of_day` + `day_of_week`), while per-account inter-arrivals (whose typical gaps are hours/days) calibrate account-level burstiness.

---

## 6. Account Statistics & Activity-Class Binning

### 6.1 Per-Account Summary (`account_summary.parquet`)

Computed over the union of all `AccountId`s appearing as `source_account` or `destination_account` in normal transactions, sorted ascending by `account_id`:

| Column | Arrow Type | Definition |
| --- | --- | --- |
| `account_id` | `UInt64` | Synthetic `AccountId` |
| `home_bank` | `UInt32` | Modal bank across outgoing (`source_bank`) and incoming (`destination_bank`) txs; ties broken by smallest `BankId` |
| `multi_bank_flag` | `Boolean` | `true` if the account appeared under $> 1$ distinct bank ID |
| `tx_out_count` | `UInt64` | Count of normal transactions where `source_account == account_id` |
| `tx_in_count` | `UInt64` | Count of normal transactions where `destination_account == account_id` |
| `total_tx_count` | `UInt64` | `tx_out_count + tx_in_count` |
| `distinct_out_counterparties` | `UInt64` | Distinct `destination_account`s across outgoing txs |
| `distinct_in_counterparties` | `UInt64` | Distinct `source_account`s across incoming txs |
| `first_seen_epoch_secs` | `Int64` | Minimum `timestamp_epoch_secs` across in + out txs |
| `last_seen_epoch_secs` | `Int64` | Maximum `timestamp_epoch_secs` across in + out txs |
| `active_span_secs` | `Int64` | `last_seen_epoch_secs - first_seen_epoch_secs` |
| `preferred_format` | `Utf8` | Modal `payment_format` (outgoing preferred; fallback to incoming if `tx_out_count == 0`); ties broken lexicographically |
| `preferred_currency` | `Utf8` | Modal currency (`currency_sent` on outgoing; fallback to `currency_received` on incoming); ties broken lexicographically |
| `activity_class` | `UInt8` | Assigned quantile bin `0..K-1` (Section 6.3) |

### 6.2 Per-Account Amounts by Currency

To keep `account_summary.parquet` fixed-width and dataset-independent, per-account amount totals by currency are stored in a companion summary inside `profile.json` (distributional quantiles of per-account total outgoing and incoming major-unit volumes per currency) rather than dynamic currency columns.

### 6.3 Deterministic Activity-Class Binning Rule

Let $K$ be the target number of activity classes (configurable in `configs/profile.toml`, default $K = 5$).

1. Sort all normal accounts' `total_tx_count` values ascending: $c_{(0)} \le c_{(1)} \le \dots \le c_{(M-1)}$.
2. Compute raw interior quantile edges at $p_j = j / K$ for $j = 1, \dots, K-1$ using R Type 7 interpolation, taking $\tau_j = \lfloor q(p_j) \rfloor$.
3. Deduplicate strictly increasing interior cutpoints $\tau'_1 < \tau'_2 < \dots < \tau'_{K'-1}$ (handling heavy ties at small counts such as `total_tx_count == 1`). The effective class count is $K' \le K$.
4. Assign account $a$ with count $c_a$ to the smallest class $k \in \{0, \dots, K'-1\}$ such that $c_a \le \tau'_{k+1}$ (with $\tau'_{K'} = \infty$).
5. Record `num_activity_classes = K'` and exact `[min_count, max_count, account_count, tx_share]` bounds per class in `profile.json`.

### 6.4 Optional Companion Accounts File Enrichment (`HI-Small_accounts.csv`)

When `[companion].accounts_file` is configured and exists on disk (e.g., `data/raw/HI-Small_accounts.csv`):

* The profiler parses the companion accounts file in a read-only pass (zero raw account/bank/entity names written to output, per D14) and records an optional `companion_accounts` block in `profile.json`:
* `total_registered_accounts`: total rows in `HI-Small_accounts.csv`
* `active_normal_accounts_overlap`: how many appear in normal transactions vs. dormant (`0`-tx) accounts
* `entity_type_distribution`: frequency & probability table of account entity classes (e.g., Individual, Corporation, Partnership, Sole Proprietorship) if an entity column is present
* `home_bank_agreement_rate`: fraction of active accounts whose transaction-derived `home_bank` matches their bank in `HI-Small_accounts.csv`


* If the companion file is absent for another dataset, `companion_accounts` is `null` and core profiling succeeds identically.

---

## 7. Relational / Graph Statistics

Computed strictly on the normal transaction multigraph $G = (V, E)$ where $V$ is the set of active normal accounts and $E$ is the multiset of directed transactions $(u \to v)$:

| Statistic | Exact Definition | Storage |
| --- | --- | --- |
| **Directed transaction degree** | Histograms of `tx_out_count` and `tx_in_count` per account | `degree_distributions.parquet` (`kind="tx_out" | "tx_in"`) |
| **Unique-counterparty degree** | Histograms of `distinct_out_counterparties` and `distinct_in_counterparties` | `degree_distributions.parquet` (`kind="unique_out" | "unique_in"`) |
| **Repeated-counterparty rate** | $1 - \frac{ | E_{\text{unique}} |
| **Bank-to-bank matrix** | Sparse directed `(source_bank, destination_bank, count, empirical_prob)` | `bank_transitions.parquet` |
| **Self-loop rate** | $ | {e \in E : u = v} |
| **Edge reciprocity** | Among simple non-self directed edges $E^* = \{(u, v) \in E_{\text{unique}} : u \ne v\}$, fraction where $(v, u) \in E^*$ | Scalar in `profile.json` |
| **Volume reciprocity** | Among non-self transactions $E_{\text{ns}}$, fraction of transactions on edges $(u, v)$ where $(v, u) \in E^*$ | Scalar in `profile.json` |
| **Weakly connected components (WCC)** | Exact union-find over undirected projection of $E$ across $V$; record component count, giant component fraction, and full size histogram | Summary in `profile.json` + histogram in `wcc_sizes.parquet` |
| **Local clustering (Optional, Expensive)** | Disabled by default (`compute_clustering = false`). When enabled: undirected simple projection without self-loops; sample $M$ nodes (default `10,000`) with degree $\ge 2$ deterministically via `Philox4x32-10(subsampling_seed)` and compute mean local clustering coefficient $\bar{C} = \frac{1}{M}\sum_{v} \frac{2 T(v)}{d(v)(d(v)-1)}$. | Optional block in `profile.json` |

---

## 8. Laundering Calibration Profile (Separate Artifact — D08)

Written exclusively to `output/profiles/<dataset_name>/laundering/laundering_profile.json`. **Never** loaded by `styx-generator`.

1. **Label summary (from `labels.parquet` + `transactions.parquet`):**
* `laundering_tx_count`, `total_tx_count`, `prevalence_rate = laundering_tx_count / total_tx_count`
* Per-`(currency, payment_format)` amount summaries (same schema as Section 3) on `is_fraud == true` rows
* `laundering_self_loop_rate`, `laundering_same_bank_rate`, `unique_laundering_accounts`


2. **Patterns file calibration (from `HI-Small_patterns.txt`, if present):**
* Parses `BEGIN LAUNDERING ATTEMPT - <TYPOLOGY>[: <SUBTYPE>]` ... `END LAUNDERING ATTEMPT` blocks.
* Records `total_attempts`, `total_pattern_tx_rows`, and reconciliation difference against `laundering_tx_count` (accounting for transactions participating in overlapping patterns or ungrouped labels).
* For each typology family (`FAN-OUT`, `FAN-IN`, `GATHER-SCATTER`, `SCATTER-GATHER`, `CYCLE`, `RANDOM`, `BIPARTITE`, `STACK`, plus any unseen family):
* `attempt_count` and share of attempts
* Distribution (`min`, `mean`, `median`, `p90`, `max`) of:
* `tx_per_attempt` (transaction count per scenario)
* `unique_accounts_per_attempt`
* `duration_secs` (`max_ts - min_ts` within attempt)
* `total_amount_log` (log major-unit amount per transaction)







---

## 9. Determinism Guarantee Across Runs & Thread Counts (D12)

Running the profiler twice—or with `RAYON_NUM_THREADS=1` vs `RAYON_NUM_THREADS=4`—must yield **byte-identical** `profile.json`, `laundering_profile.json`, and Parquet sidecars:

1. **Deterministic containers only:** `BTreeMap`, `BTreeSet`, and explicitly sorted `Vec`s everywhere; zero `HashMap`/`HashSet` iteration in output or reduction paths.
2. **Thread-count invariant floating-point reductions:**
* Counts and integer sums use exact `u64` / `i128` accumulators.
* Per-stratum `f64` log-amounts are sorted ascending (`f64::total_cmp`) before computing quantiles and two-pass Neumaier-compensated sums (`mean`, $M_2$, $M_3$, $M_4$). Because the input sequence to every `f64` reduction is identically ordered regardless of parallelism, ULP drift across thread counts is strictly zero.


3. **Canonical serialization:**
* Normalize `-0.0` to `0.0` before serializing any `f64`.
* Never emit `NaN` or `Inf` (mapped to JSON `null` per edge-case policies).
* Deterministic `BTreeMap` key order in JSON; deterministic ascending primary-key sort order and fixed row-group size in every Parquet sidecar.


4. **Verification test (Gate 4):** Run profiler twice with `threads=1` and `threads=4` into separate temp directories and assert identical `sha256sum` across `profile.json`, `laundering_profile.json`, and every `*.parquet` sidecar.

---

## 10. Downstream Consumer Map

| Profile Section / Artifact | Downstream Consumer Crate | Phase | Purpose |
| --- | --- | --- | --- |
| Numeric log-space moments, quantiles, rounding, FX ratios | `styx-generator` (`distributions`) | Phase 5 | Parametric/empirical amount samplers & two-leg FX model |
| Categorical marginals & Dirichlet-smoothed conditionals | `styx-generator` (`distributions`, `registry`) | Phase 5–6 | Currency, format, and bank-to-bank sampling |
| `temporal_series`, `hour_of_day`, `day_of_week`, burstiness | `styx-generator` (`temporal`, `clock`) | Phase 5–6 | Event-time arrival rate curve & per-account inter-arrival gaps |
| `account_summary.parquet` & activity-class boundaries | `styx-generator` (`account_model`, `registry`) | Phase 5–6 | Synthetic population initialization & degree/activity assignment |
| `degree_distributions`, `pair_multiplicity`, `wcc_sizes`, reciprocity, self-loop rate | `styx-generator` & `styx-validation` | Phase 6, 8 | Counterparty reuse calibration & structural graph fidelity checks |
| Full `profile.json` + sidecars | `styx-validation` | Phase 8 | Reference distribution for KS $D$, Wasserstein, JSD, Cramér's $V$ |
| `laundering_profile.json` | `styx-typologies` & `styx-fraud` | Phase 9–10 | Typology scenario length, duration, and amount parameter calibration (D08) |

```

---

### Exact Gate Commands (Run in Order)

Also update the `[companion]` filenames in `configs/adapters/ibm_aml_hi_small.toml` to match your exact lowercase filenames (`HI-Small_accounts.csv` and `HI-Small_patterns.txt`) so Phase 4 loads them without a path mismatch:

```bash
cd ~/projects/AML-Sim-Engine

# 1. Align companion filenames in configs/adapters/ibm_aml_hi_small.toml to exact lowercase names
sed -i 's/HI-Small_Accounts.csv/HI-Small_accounts.csv/; s/HI-Small_Patterns.txt/HI-Small_patterns.txt/' \
  configs/adapters/ibm_aml_hi_small.toml
grep -A2 '^\[companion\]' configs/adapters/ibm_aml_hi_small.toml

# 2. Verify all 10 specification sections exist in docs/PROFILE_SPEC.md
grep -E "^## [0-9]+\." docs/PROFILE_SPEC.md

# 3. Commit P4.1
git add docs/PROFILE_SPEC.md configs/adapters/ibm_aml_hi_small.toml
git commit -m "P4.1: author statistical profile specification with exact formulas and determinism contract"

```

---

### Done / Remaining

* **Done (`P4.1`):** `docs/PROFILE_SPEC.md` authored with exact formulas for every numeric, categorical, temporal, account (including optional `HI-Small_accounts.csv` enrichment), relational, and laundering calibration statistic, explicit Dirichlet smoothing and minute-resolution caveats, byte-identical determinism guarantees, and downstream consumer mapping.
* **Remaining in Phase 4:**
* **P4.2** — Implement the Rust statistical profiler in `styx-data` (`configs/profile.toml`, Parquet sidecars, `profile.json`, `laundering_profile.json`, and determinism tests).
* **P4.3** — Independent Python cross-check (`python/analysis/01_profile_crosscheck.py`) verifying Rust vs. Python statistical agreement (**Gate 4**).