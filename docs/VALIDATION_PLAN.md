# Styx Validation Plan v1 (Pre-Registered)

- **Status:** FROZEN prior to P8.2 implementation (`validation-plan-frozen`)
- **Scope:** Normal-population synthetic data fidelity, structural realism, and privacy/anti-memorization validation for **Milestone 1 (v1 generator)**
- **Governing Decisions:**
  - **D05:** Strict physical and schema separation between model-ready datasets and ground-truth labels.
  - **D09:** Evaluate fidelity via bounded or scale-normalized **effect sizes** with bootstrap confidence intervals — never raw hypothesis-test $p$-values.
  - **D11 / D12:** All validation sampling and bootstrap resampling use deterministic counter-based `Philox4x32-10` streams so validation reports are reproducible bit-for-bit.
  - **D14:** Zero leakage of original raw identifiers; zero synthetic-to-original ID collisions.

---

## 1. Pre-Registration & Governance Rule

All metric definitions, sample sizes, holdout splits, bootstrap procedures, and numeric acceptance thresholds in this document are **frozen before P8.2 is implemented or executed**.

1. **No silent threshold edits:** Once tagged `validation-plan-frozen`, no numeric threshold in Sections 4–5 may be modified in place to make a failing run pass.
2. **Amendment procedure:** If a metric formula has a mathematical bug or a threshold must be refined for v2, append a dated entry to **Section 7 (Amendment Log)** preserving the original frozen value, the rationale, and the new commit/tag.
3. **Reporting obligation:** `styx validate` must report every metric in this plan regardless of Pass/Warn/Fail status, alongside the reference-to-holdout noise floor.

---

## 2. Holdout Protocol (Train vs. Unseen Data Separation)

All Milestone-1 statistical validation is performed exclusively on **non-laundering (`Is Laundering = 0`)** reference records. Comparing synthetic data only against the data used to fit the profiler cannot distinguish genuine generative fidelity from overfitting or memorization. Therefore, Styx enforces a **three-way evaluation protocol** across two complementary splits:

### 2.1 Primary Split — 80/20 Deterministic Random Transaction Holdout (Fidelity & Privacy)
- **Split rule:** For each non-laundering canonical row at zero-based index $i$, compute
  $$b_i = \text{u64\_le}(\text{SHA-256}(\texttt{"holdout\_v1:"} \,\|\, i_{\text{u64\_le}})[0..8]) \bmod 100.$$
  - $b_i \in [0, 80) \implies \text{REF\_TRAIN}$ ($\approx 4.06\text{M}$ rows on HI-Small).
  - $b_i \in [80, 100) \implies \text{REF\_HOLDOUT}$ ($\approx 1.01\text{M}$ rows on HI-Small).
- **Profiling & generation:**
  1. Fit the statistical profile bundle **strictly on `REF_TRAIN`** (never touching `REF_HOLDOUT`).
  2. Generate two synthetic datasets using fixed validation seeds:
     - **`SYN_HOLD`:** matched to $|\text{REF\_HOLDOUT}|$ transactions for direct holdout comparison (account-level and graph metrics require scale-matched transaction counts).
     - **`SYN_FULL`:** matched to $|\text{REF\_TRAIN}|$ (or full reference scale) for population scaling and registry-scale privacy checks.
- **Three-way metric reporting:** For every fidelity metric $M$, compute and report:
  1. **$M(\text{SYN\_HOLD}, \text{REF\_HOLDOUT})$** — **Primary acceptance statistic** (fidelity to unseen data).
  2. **$M(\text{SYN\_HOLD}, \text{REF\_TRAIN})$** — Fidelity to profiled training data.
  3. **$M(\text{REF\_TRAIN}, \text{REF\_HOLDOUT})$** — Irreducible empirical noise floor between two splits of the real data.
- **Overfitting / memorization check:** Flag a warning whenever $M(\text{SYN\_HOLD}, \text{REF\_TRAIN})$ is strictly lower than $M(\text{SYN\_HOLD}, \text{REF\_HOLDOUT})$ with non-overlapping 95% bootstrap CIs, or when Privacy metric **P2** indicates synthetic records sit closer to `REF_TRAIN` than `REF_HOLDOUT` does.

### 2.2 Secondary Split — 70/30 Chronological Temporal Holdout (Non-Stationarity Check)
- **Split rule:** Sort non-laundering reference records by UTC timestamp and partition the elapsed time span $[t_{\min}, t_{\max}]$ at $t_{\text{cut}} = t_{\min} + 0.70\,(t_{\max} - t_{\min})$:
  - $t < t_{\text{cut}} \implies \text{TEMP\_TRAIN}$
  - $t \ge t_{\text{cut}} \implies \text{TEMP\_HOLDOUT}$
- **Purpose:** Profile on `TEMP_TRAIN`, generate `SYN_TEMP` over the holdout duration, and compare $M(\text{SYN\_TEMP}, \text{TEMP\_HOLDOUT})$ against the natural calendar drift $M(\text{TEMP\_TRAIN}, \text{TEMP\_HOLDOUT})$ on temporal metrics (**T1–T3**). This prevents real-world non-stationarity in the reference dataset from being misclassified as generator error.

---

## 3. Effect-Size Interpretation Rule (D09) & Bootstrap CI Procedure

### 3.1 Why Effect Sizes Only (D09)
At $N \ge 10^6$ transactions, standard two-sample tests (KS, $\chi^2$, Mann–Whitney) achieve near-100% power against microscopic differences, rejecting with $p < 10^{-100}$ even when two distributions are visually and practically indistinguishable. Accordingly:
- **No $p$-values are computed or gated on.**
- Every metric is expressed as a **bounded divergence** ($\text{KS } D \in [0, 1]$, $\text{JSD}_2 \in [0, 1]$ bits, Cramér's $V \in [0, 1]$, normalized Frobenius distance), a **scale-free distance** ($W_1 / \text{IQR}$ on $\log_{10}$-amounts), or a **holdout-normalized privacy ratio**.

### 3.2 Deterministic Bootstrap CI Procedure
- **RNG:** `Philox4x32-10` under a dedicated validation seed (`validation_seed = 0x5759_5808` by default), keyed deterministically by `(metric_id, replicate_idx)`.
- **Replicates ($B$):**
  - **$B = 200$** for univariate, multivariate, temporal, and account-level metrics.
  - **$B = 100$** for network and privacy DCR metrics (higher per-replicate compute cost).
- **Resampling unit (matched to dependence structure):**
  - *Transaction-level (Univariate, Multivariate, P1, P4):* i.i.d. nonparametric bootstrap with replacement of transaction records (stratified by conditioning key for conditional metrics **M2–M4**).
  - *Temporal (**T1–T3**):* **UTC day-block bootstrap** (resampling whole UTC calendar days with replacement) so intra-day diurnal autocorrelation is preserved.
  - *Account-level (**A1–A4**) & Network (**N1–N4**):* **account-level bootstrap** (resampling accounts with replacement for **A1–A4** and degree metrics **N1–N2**; deterministic induced-subgraph subsampling of $k = \min(100\text{k}, 0.5\,|V|)$ accounts across $B = 100$ replicates for **N3–N4**).
  - *Privacy DCR (**P2**):* bootstrap over the $n_{\text{probe}} = 50\text{k}$ probe distances.
- **Confidence interval:** Two-sided percentile 95% CI $[\hat{\theta}_{0.025}, \hat{\theta}_{0.975}]$.

### 3.3 Pass / Warn / Fail Decision Rules

For **upper-bounded distance metrics** with pre-registered threshold $\tau$ (lower is better):
- **PASS:** $\hat{\theta} \le \tau$ **and** $\hat{\theta}_{0.975} \le 1.10\,\tau$.
- **WARN:** ($\hat{\theta} \le \tau$ and $\hat{\theta}_{0.975} > 1.10\,\tau$) **or** ($\tau < \hat{\theta} \le 1.25\,\tau$).
- **FAIL:** $\hat{\theta} > 1.25\,\tau$.

For **lower-bounded privacy ratio metrics** (**P2** DCR quantile ratios) with threshold $\tau_{\min} = 0.90$ (higher is better):
- **PASS:** $\hat{\theta} \ge \tau_{\min}$ **and** $\hat{\theta}_{0.025} \ge 0.85$.
- **WARN:** $\hat{\theta} \ge \tau_{\min}$ and $\hat{\theta}_{0.025} < 0.85$.
- **FAIL:** $\hat{\theta} < \tau_{\min}$.

For **exact zero-tolerance hard gates** (**P3** ID collisions):
- **PASS:** Observed count $= 0$.
- **FAIL:** Observed count $> 0$ (no WARN band).

---

## 4. Metric Specifications & Pre-Registered v1 Thresholds

Notation:
- Amounts are evaluated in major currency units after converting minor units via each currency's registered exponent $e_c$: $a = \text{minor\_units} / 10^{e_c}$, transformed as $x = \log_{10}(a + \epsilon)$ with $\epsilon = 10^{-2}$.
- $\text{IQR}(X) = Q_{0.75}(X) - Q_{0.25}(X)$ computed on `REF_HOLDOUT` (guarded with floor $10^{-6}$).
- $\text{JSD}_2(P, Q) = \frac{1}{2} \sum_k P_k \log_2 \frac{P_k}{M_k} + \frac{1}{2} \sum_k Q_k \log_2 \frac{Q_k}{M_k}$ where $M = \frac{1}{2}(P + Q)$, in **bits** ($\in [0, 1]$).

---

### 4.1 Family U — Univariate Fidelity

| ID | Metric & Mathematical Definition | Data Type / Columns | Sample Sizes | Aggregation | Bootstrap CI | v1 Pass Threshold ($\tau$) | Interpretation Rule |
|---|---|---|---|---|---|---|---|
| **U1** | **Two-Sample KS Statistic:** $D = \sup_x \|F_{\text{syn}}(x) - F_{\text{ref}}(x)\|$ | Continuous: $\log_{10}(a_{\text{sent}} + \epsilon)$, $\log_{10}(a_{\text{recv}} + \epsilon)$ | Full holdout ($\sim 1\text{M}$ vs $1\text{M}$) | Global + frequency-weighted mean over currencies with $n_{\text{ref}} \ge 1\text{k}$ (also report worst stratum) | $B = 200$, tx-level | Global $D \le \mathbf{0.08}$; Weighted stratum $D \le \mathbf{0.10}$ | Maximum CDF discrepancy; $0.08$ caps worst-case cumulative probability drift at 8 percentage points. |
| **U2** | **IQR-Normalized 1-Wasserstein:** $W_1(X_{\text{syn}}, X_{\text{ref}}) / \text{IQR}(X_{\text{ref}})$ | Continuous: $\log_{10}(a_{\text{sent}} + \epsilon)$, $\log_{10}(a_{\text{recv}} + \epsilon)$ | Full holdout | Global + frequency-weighted mean across currencies ($n_{\text{ref}} \ge 1\text{k}$) | $B = 200$, tx-level | Global $\le \mathbf{0.08}$; Weighted stratum $\le \mathbf{0.12}$ | Average earth-mover shift expressed as a fraction of the reference interquartile spread (scale-invariant). |
| **U3** | **Jensen–Shannon Divergence ($\text{JSD}_2$)** in bits | Categorical: `payment_format`, `currency_sent`, `currency_received`, `is_same_bank`, `is_cross_currency` | Full holdout | Per column (global) | $B = 200$, tx-level | Each column $\le \mathbf{0.010}$ bits | Symmetric bounded divergence; $0.010$ bits corresponds to $\approx 0.12$ L1/TV variation across categories. |
| **U4** | **Homogeneity Cramér's $V$:** $\sqrt{\chi^2 / N_{\text{total}}}$ on the $2 \times K$ (`ref`/`syn` $\times$ category) table | Categorical: same 5 columns as **U3** | Balanced $n_{\text{ref}} = n_{\text{syn}} = \min(N, 1\text{M})$ | Per column (global) | $B = 200$, tx-level | Each column $\le \mathbf{0.05}$ | Standard effect size for categorical homogeneity ($V < 0.05$ = negligible association between source label and category). |
| **U5** | **Quantile Max-Abs-Error:** $\max_{q \in Q} \|F^{-1}_{\text{syn}}(q) - F^{-1}_{\text{ref}}(q)\|$ on $\log_{10}(a + \epsilon)$ | Continuous: `amount_sent`, `amount_received`; $Q_{\text{core}} = \{.01, .05, .10, .25, .50, .75, .90, .95, .99\}$, $Q_{\text{tail}} = \{.999\}$ | Full holdout | Global (core and tail reported separately) | $B = 200$, tx-level | Core $\le \mathbf{0.25}$ decades; Tail ($p_{99.9}$) $\le \mathbf{0.50}$ decades | $0.25$ decades $\approx 1.78\times$ worst-case quantile ratio across 1st–99th percentiles; $0.50$ decades $\approx 3.16\times$ at the extreme $p_{99.9}$ tail. |

---

### 4.2 Family M — Multivariate Fidelity

| ID | Metric & Mathematical Definition | Data Type / Columns | Sample Sizes | Aggregation | Bootstrap CI | v1 Pass Threshold ($\tau$) | Interpretation Rule |
|---|---|---|---|---|---|---|---|
| **M1** | **Correlation Matrix Frobenius Distance:** $d_F = \frac{1}{\sqrt{d(d-1)}} \|R_{\text{syn}} - R_{\text{ref}}\|_F$ where $R$ is the $d \times d$ Spearman rank correlation matrix | Mixed numeric/binary ($d = 5$): $\log_{10}(a_{\text{sent}} + \epsilon)$, $\log_{10}(a_{\text{recv}} + \epsilon)$, `hour_of_day`, `is_same_bank`, `is_cross_currency` | Deterministic stratified subsample $250\text{k}$ vs $250\text{k}$ | Global | $B = 200$, tx-level | Normalized $d_F \le \mathbf{0.15}$ (raw $\|\Delta R\|_F \le 0.67$) | Root-mean-square off-diagonal rank-correlation discrepancy across all feature pairs; $\le 0.15$ bounds mean correlation error. |
| **M2** | **Conditional Categorical $\text{JSD}_2$:** $\sum_c w_c \,\text{JSD}_2(P_{\text{syn}}(\cdot \mid c), P_{\text{ref}}(\cdot \mid c))$ | Fitted conditional tables: `currency_sent \| payment_format`, `currency_received \| currency_sent` | Full holdout; strata with $n_{\text{ref}} \ge 500$ | Frequency-weighted mean + worst major stratum ($n_{\text{ref}} \ge 5\text{k}$) | $B = 200$, stratified by conditioning key $c$ | Weighted $\le \mathbf{0.020}$ bits; Worst major stratum $\le \mathbf{0.060}$ bits | Verifies that Level-3 conditional categorical sampling preserves fitted dependencies across strata. |
| **M3** | **Conditional Amount Distance:** Weighted $W_1 / \text{IQR}$ and KS $D$ of $\log_{10}(a_{\text{sent}} + \epsilon) \mid (\text{currency\_sent}, \text{payment\_format})$ | Continuous conditioned on `(currency_sent, payment_format)` | Strata with $n_{\text{ref}} \ge 500$ | Frequency-weighted mean across eligible strata | $B = 200$, stratified by `(curr, fmt)` | Weighted $W_1 / \text{IQR} \le \mathbf{0.12}$; Weighted KS $D \le \mathbf{0.10}$ | Tests whether `V1AmountModel` reproduces per-currency, per-format amount distributions (not just global marginals). |
| **M4** | **Cross-Currency FX Ratio Distance:** Weighted $W_1 / \text{IQR}$ of $\log_{10}((a_{\text{recv}} + \epsilon) / (a_{\text{sent}} + \epsilon))$ | Continuous FX ratio on rows where `currency_sent != currency_received`, conditioned on `(currency_sent, currency_received)` | Cross-currency strata with $n_{\text{ref}} \ge 200$ | Frequency-weighted mean across eligible FX pairs | $B = 200$, stratified by FX pair | Weighted $W_1 / \text{IQR} \le \mathbf{0.15}$ | Verifies `V1FxModel` implied exchange rates and spread variability. |
| **M5** | **Joint 2D Histogram $\text{JSD}_2$:** $\text{JSD}_2$ over 2D contingency grids (20 equal-width $\log_{10}$-amount bins spanning $[p_{00.5}, p_{99.5}]$ + overflow bins) | Pairs: **(a)** `(format, currency_sent)`, **(b)** `(currency_sent, amt_bin)`, **(c)** `(is_same_bank, format)`, **(d)** `(hour_of_day, amt_bin)` | Full holdout | Per pair | $B = 200$, tx-level | Modeled pairs (a, b, c) $\le \mathbf{0.030}$ bits; Unmodeled emergent pair (d) $\le \mathbf{0.080}$ bits | Separates directly modeled joints (a–c) from unmodeled emergent coupling (d) tracked for v2. |

---

### 4.3 Family T — Temporal Fidelity

| ID | Metric & Mathematical Definition | Data Type / Columns | Sample Sizes | Aggregation | Bootstrap CI | v1 Pass Threshold ($\tau$) | Interpretation Rule |
|---|---|---|---|---|---|---|---|
| **T1** | **Calendar Profile $\text{JSD}_2$:** $\text{JSD}_2$ over 24-bin UTC hour-of-day, 7-bin day-of-week, and 168-bin hour-of-week histograms | `timestamp_epoch` | Full random holdout + 70/30 temporal holdout | Global (3 profiles reported separately) | $B = 200$, UTC day-block bootstrap | Hour-of-day $\le \mathbf{0.015}$ bits; Day-of-week $\le \mathbf{0.015}$ bits; Hour-of-week $\le \mathbf{0.040}$ bits | Measures diurnal and weekly traffic-shape accuracy; compared against temporal split drift $M(\text{TEMP\_TRAIN}, \text{TEMP\_HOLDOUT})$. |
| **T2** | **Inter-Arrival Distance:** $W_1 / \text{IQR}$ and KS $D$ on $\log_{10}(\Delta t + 1)$ (seconds) | Consecutive timestamps globally and within each active account ($\ge 2$ txs) | Global: all gaps; Per-account: up to $500\text{k}$ deterministically sampled gaps | Global + pooled per-account | $B = 200$, day-block (global) / account-level (per-account) | Global: $W_1/\text{IQR} \le \mathbf{0.15}$, KS $\le \mathbf{0.12}$; Per-account: $W_1/\text{IQR} \le \mathbf{0.25}$ | Global inter-arrival tests macroscopic arrival pacing; per-account inter-arrival characterizes v1 non-homogeneous Poisson baseline. |
| **T3** | **Burstiness Index Gap ($|\Delta B|$):** Goh–Barabási burstiness $B = \frac{\sigma_{\Delta t} - \mu_{\Delta t}}{\sigma_{\Delta t} + \mu_{\Delta t}} \in [-1, 1]$; distance $\|B_{\text{syn}} - B_{\text{ref}}\|$ | Inter-arrival gaps $\Delta t$ (global; and median $B_u$ across accounts with $\ge 5$ txs) | Global + all accounts with $\ge 5$ txs | Global + median across qualifying accounts | $B = 200$, day-block (global) / account-level | Global $|\Delta B| \le \mathbf{0.15}$; Per-account median $|\Delta B| \le \mathbf{0.25}$ *(v1 diagnostic baseline)* | $B \approx 0$ is Poisson, $B > 0$ is bursty; per-account $|\Delta B|$ documents the Hawkes/bursty upgrade target for v2. |

---

### 4.4 Family A — Account-Level Fidelity

*Note: All Family A comparisons use scale-matched transaction counts (`SYN_HOLD` vs `REF_HOLDOUT`, and `SYN_FULL` vs `REF_TRAIN`) because per-account counts, distinct counterparties, and active spans scale monotonically with total transactions.*

| ID | Metric & Mathematical Definition | Data Type / Columns | Sample Sizes | Aggregation | Bootstrap CI | v1 Pass Threshold ($\tau$) | Interpretation Rule |
|---|---|---|---|---|---|---|---|
| **A1** | **Per-Account Tx Count Distance:** KS $D$ and $W_1 / \text{IQR}$ on $\log_{10}(c_u + 1)$ | Active accounts: total count, outgoing count, incoming count | All active accounts in matched split ($\sim 100\text{k}\text{--}515\text{k}$) | Global across accounts (total, out, in reported) | $B = 200$, account-level | KS $D \le \mathbf{0.12}$; $W_1 / \text{IQR} \le \mathbf{0.20}$ | Verifies heavy-tailed activity-class stratification and Heaps' population scaling. |
| **A2** | **Per-Account Distinct Counterparty Count:** KS $D$ and $W_1 / \text{IQR}$ on $\log_{10}(k_u + 1)$ | Active accounts: distinct counterparty set size $k_u$ | All active accounts | Global across accounts | $B = 200$, account-level | KS $D \le \mathbf{0.15}$; $W_1 / \text{IQR} \le \mathbf{0.25}$ | Tests sticky address-book growth (`V1CounterpartyModel`) across the population. |
| **A3** | **Per-Account Active Span:** KS $D$ and $W_1 / \text{IQR}$ on normalized span $s_u = (\text{last\_seen}_u - \text{first\_seen}_u) / H \in [0, 1]$ | Multi-transaction accounts ($c_u \ge 2$) | All accounts with $\ge 2$ txs | Global across qualifying accounts | $B = 200$, account-level | KS $D \le \mathbf{0.15}$; $W_1 / \text{IQR} \le \mathbf{0.20}$ | Verifies account lifecycle persistence across the simulation horizon $H$. |
| **A4** | **Dormant Account Fraction Gap:** $\|\pi_{\text{dormant, syn}} - \pi_{\text{dormant, ref}}\|$ | Full account registry (evaluated when companion accounts file is available) | All registered accounts ($|V_{\text{active}}| + |V_{\text{dormant}}|$) | Global | $B = 200$, account-level | $\le \mathbf{0.005}$ (0.5 percentage points) | Ensures registered zero-transaction accounts match the profiled dormant ratio. |

---

### 4.5 Family N — Network / Graph Fidelity (`TransactionGraphView`)

*Note: Evaluated on scale-matched directed multigraphs constructed via `TransactionGraphView` (`SYN_HOLD` vs `REF_HOLDOUT`).*

| ID | Metric & Mathematical Definition | Data Type / Columns | Sample Sizes | Aggregation | Bootstrap CI | v1 Pass Threshold ($\tau$) | Interpretation Rule |
|---|---|---|---|---|---|---|---|
| **N1** | **Degree Distribution Distance:** KS $D$ and $W_1 / \text{IQR}$ on $\log_{10}(\text{deg}_{\text{out}} + 1)$ and $\log_{10}(\text{deg}_{\text{in}} + 1)$ | Directed multigraph node out-degree and in-degree (and simple-graph unique degree) | Full matched graph | Global (out-degree & in-degree reported separately) | $B = 100$, account-level | KS $D \le \mathbf{0.15}$; $W_1 / \text{IQR} \le \mathbf{0.25}$ | Tests hub formation and preferential attachment tail shape. |
| **N2** | **Repeated-Pair & Self-Loop Fidelity:** (a) $\text{JSD}_2$ on edge multiplicity bins $\{1, 2, 3\text{--}5, 6\text{--}20, 21+\}$; (b) $\|\text{rep\_rate}_{\text{syn}} - \text{rep\_rate}_{\text{ref}}\|$; (c) $\|\text{self\_loop}_{\text{syn}} - \text{self\_loop}_{\text{ref}}\|$ | Directed `(from_account, to_account)` pairs in multigraph | Full matched graph | Global | $B = 100$, edge/pair bootstrap | Multiplicity $\text{JSD}_2 \le \mathbf{0.050}$ bits; $|\Delta \text{rep\_rate}| \le \mathbf{0.08}$; $|\Delta \text{self\_loop}| \le \mathbf{0.02}$ | Directly audits stickiness / address-book reuse and self-loop (`Reinvestment`) realism. |
| **N3** | **Reciprocity Gap ($|\Delta r|$):** $r = \frac{\|\{(u,v) \in E_s : (v,u) \in E_s,\, u \neq v\}\|}{\|E_s^{\text{non-self}}\|}$; distance $\|r_{\text{syn}} - r_{\text{ref}}\|$ | Simple directed graph $E_s$ (deduplicated non-self edges) | Full matched graph | Global | $B = 100$, induced subgraph ($k = 100\text{k}$ nodes) | $|\Delta r| \le \mathbf{0.10}$ *(v1 diagnostic baseline)* | v1 counterparty memory tracks outgoing pairs without explicit incoming-reply bias; establishes the v1 baseline for v2 reciprocal memory. |
| **N4** | **Weakly Connected Component (WCC) Distribution:** (a) $\text{JSD}_2$ over log-binned WCC sizes $\{1, 2, 3\text{--}5, 6\text{--}20, 21\text{--}100, 101\text{--}1000, >1000\}$; (b) giant component share gap $\|f_{\text{GCC, syn}} - f_{\text{GCC, ref}}\|$ | Undirected projection of transaction graph | Full matched graph | Global | $B = 100$, induced subgraph ($k = 100\text{k}$ nodes) | WCC $\text{JSD}_2 \le \mathbf{0.080}$ bits; $|\Delta f_{\text{GCC}}| \le \mathbf{0.10}$ | Detects graph fragmentation or artificial over-percolation into a single mega-component. |

---

### 4.6 Family P — Privacy & Anti-Memorization

*Note: All privacy metrics treat `REF_HOLDOUT` vs `REF_TRAIN` as the natural population baseline; a synthetic generator passes only when its exposure to `REF_TRAIN` does not exceed unseen real data (`REF_HOLDOUT`).*

| ID | Metric & Mathematical Definition | Data Type / Columns | Sample Sizes | Aggregation | Bootstrap CI | v1 Pass Threshold ($\tau$) | Interpretation Rule |
|---|---|---|---|---|---|---|---|
| **P1** | **Exact Quasi-Identifier Duplicate Rate:** Fraction of records in probe set matching any record in `REF_TRAIN` identically on tuple `(hour_of_day, payment_format, currency_sent, currency_received, amount_sent_minor, amount_received_minor)` | Transaction quasi-identifier tuple (excludes synthetic IDs & calendar date) | Full `SYN_HOLD` & `REF_HOLDOUT` ($\sim 1\text{M}$) against full `REF_TRAIN` ($\sim 4\text{M}$) | Global (ratio vs holdout baseline) | $B = 200$, probe-level | $\text{dup}(\text{SYN}, \text{TRAIN}) \le \max\!\big(1.25 \cdot \text{dup}(\text{HOLDOUT}, \text{TRAIN}),\; \mathbf{0.005}\big)$ | Ensures exact record collisions reflect common round amounts/formats, not training-row memorization. |
| **P2** | **Distance-to-Closest-Record (DCR) vs. Holdout:** Mixed distance $d(x, y) = \frac{1}{7}\big(\sum_{j \in \text{cont}} \frac{\|x_j - y_j\|}{\text{IQR}_j} + d_{\text{cyc}}(\text{hour}) + \sum_{k \in \text{cat}} \mathbf{1}[x_k \neq y_k]\big)$ over $\log a_{\text{sent}}$, $\log a_{\text{recv}}$, cyclical `hour_of_day`, `format`, `curr_sent`, `curr_recv`, `is_same_bank`. Compare $\text{DCR}(\text{SYN}, \text{TRAIN})$ vs $\text{DCR}(\text{HOLDOUT}, \text{TRAIN})$ and compute share $p_{\text{closer}} = P(\text{DCR}_{\text{SYN}\to\text{TRAIN}} < \text{DCR}_{\text{SYN}\to\text{HOLDOUT}})$. | Standardized mixed transaction feature vector ($7$ features) | $n_{\text{probe}} = 50\text{k}$ (stratified) against $n_{\text{ref}} = 200\text{k}$ from `REF_TRAIN` and $200\text{k}$ from `REF_HOLDOUT` | Global quantiles ($p_{05}, p_{50}$) + closer-to-train share | $B = 100$, probe-level | $p_{05}\text{ ratio} \ge \mathbf{0.90}$; $p_{50}\text{ ratio} \ge \mathbf{0.90}$; $p_{\text{closer}} \le \mathbf{0.52}$ | Hard privacy gate: synthetic records must not sit systematically closer to training records than unseen holdout records do. |
| **P3** | **ID Collisions (`D14`):** Count of overlaps between synthetic `AccountId` / `BankId` values (and their `SHA-256("orig:" \|\| id)` hashes) and profile-time original ID hashes | All minted `AccountId`s and `BankId`s | 100% of synthetic registry vs 100% of profile-time ID hash set | Global | None (exact census) | **Strictly $= \mathbf{0}$** *(hard gate)* | Zero-tolerance check guaranteeing opaque `IdMint` non-collision without ever persisting raw original IDs. |
| **P4** | **Rare-Combination Exposure:** Let $R_{\le 2}$ be quasi-identifier tuples `(format, curr_sent, curr_recv, round(log10_amt, 0.05), is_same_bank)` appearing $\le 2$ times in `REF_TRAIN`. Compare fraction of $R_{\le 2}$ appearing in `SYN_HOLD` vs `REF_HOLDOUT`. | Rare quasi-identifier tuples | Full `REF_TRAIN`, `SYN_HOLD`, `REF_HOLDOUT` | Global | $B = 200$, probe-level | $\text{exp}(\text{SYN}) \le \max\!\big(1.25 \cdot \text{exp}(\text{HOLDOUT}),\; \mathbf{0.001}\big)$ | Prevents rare attribute combinations in the training tail from being leaked or over-reproduced. |

---

## 5. Milestone-1 Gate Criteria & Known v1 Model Scope

Milestone 1 (`phase-8-done`) passes when **all** of the following hold on the HI-Small holdout evaluation (`SYN_HOLD` vs `REF_HOLDOUT`):

1. **Structural Integrity Prerequisite:** `styx verify` and `styx check` pass with **0 violations** (exit `0`).
2. **Hard Privacy Gates:** **P1**, **P2**, **P3** ($= 0$), and **P4** all **PASS** (zero privacy failures permitted).
3. **Core Fidelity Gates:**
   - **Univariate (U1–U5):** All 5 metrics **PASS** (at most 1 **WARN**, 0 **FAIL**).
   - **Multivariate (M1–M5):** **M1–M4** and modeled pairs **M5(a–c)** **PASS** (at most 1 **WARN**, 0 **FAIL**).
   - **Temporal (T1, T2 global):** **PASS**.
   - **Account-Level (A1–A4) & Network (N1, N2, N4):** **PASS** (at most 2 **WARN** across Families A & N combined, 0 **FAIL**).
4. **Tracked v1 Diagnostic Baselines (Non-Blocking for M1 if Documented):**
   - **M5(d)** unmodeled `(hour_of_day, amt_bin)` coupling, **T3** per-account burstiness, and **N3** graph reciprocity are evaluated and reported in full against their pre-registered thresholds. Because v1 intentionally uses an hourly non-homogeneous Poisson schedule and unidirectional sticky preferential attachment, any **WARN/FAIL** on these three specific sub-metrics must be documented in the Milestone-1 Validation Report (`docs/VALIDATION_REPORT_v1.md`) as concrete v2 modeling priorities rather than silently ignored.

---

## 6. Report Output Schema (`styx validate`)

`styx validate <EXPORT_DIR> --profile <PROFILE_DIR> --holdout <HOLDOUT_DIR>` will emit:
1. **`validation_report.json`** — Machine-readable report containing git commit, `simulation_id`, holdout split hashes, and for every metric ID (`U1`–`P4`): `syn_vs_holdout`, `syn_vs_train`, `train_vs_holdout`, `ci_low`, `ci_high`, `threshold`, and `status` (`PASS` / `WARN` / `FAIL`).
2. **`validation_report.md`** — Human-readable Markdown summary with per-family tables, three-way comparison columns, memorization flags, and Milestone-1 Gate verdict.

---

## 7. Amendment Log

| Date (UTC) | Tag | Metric(s) | Original Frozen Value | Amended Value | Rationale |
|---|---|---|---|---|---|
| 2026-12-11 | `validation-plan-frozen` | All (`U1`–`P4`) | Initial freeze | — | Pre-registered prior to P8.2 implementation. |