Write `docs/MODEL_SPEC.md` with the specification below, commit it to record the Phase 5.1 modelling decisions, and proceed to `P5.2`.

### 1. `docs/MODEL_SPEC.md`

```markdown
# STYX PROTOCOL — Generative Model Specification (Prototype v1 & Upgrade Path)

**Status:** Approved v1 (Phase 5 — `P5.1`)
**Crate Target:** `rust/crates/styx-generator` (`P5.2`, `P5.3`, Phase 6)
**Empirical Inputs:** `output/profiles/<dataset>/normal/profile.json` & Parquet sidecars (`docs/PROFILE_SPEC.md`, `docs/PROFILE_FINDINGS.md`)
**Strict Isolation Guarantee (D08):** `styx-generator` reads **only** `normal/profile.json` and its Parquet sidecars. Laundering calibration artifacts (`laundering/laundering_profile.json`) are never loaded or referenced by the normal population generator.

---

## 1. Design Principles & Replaceable Trait Architecture

Prototype v1 chooses the **simplest statistically defensible model** for each variable group, calibrated directly to the empirical findings in `docs/PROFILE_FINDINGS.md`. Every stochastic component sits behind an object-safe, deterministic Rust trait (`Send + Sync`) parameterized exclusively by explicit `Philox4x32-10` substreams (`D11`, `D12`), allowing v2 upgrades (e.g., Hawkes arrival processes or neural/copula joint samplers) to swap in without altering simulation orchestration or output Parquet schemas.

| Variable Group | v1 Model Choice | Rust Trait Boundary (`styx-generator`) | v2 Upgrade Path |
|---|---|---|---|
| **Amounts (Primary Leg)** | Stratified piecewise-linear empirical inverse-CDF with log-space jitter + rounding snap + currency backoff | `AmountModel` | Parametric log-normal + Generalized Pareto tail splice (`POT`) |
| **Two-Leg FX / Equality** | Bernoulli same-currency exact-match gate + empirical `(c_sent, c_recv)` log-ratio quantile sampler | `FxModel` | Time-varying FX rate curve with bid/ask spread noise |
| **Categoricals** | Empirical Bayes / Dirichlet-smoothed CPTs + sparse bank-transition alias/CDF sampler | `CategoricalModel` | Account-conditioned hierarchical logistic / gradient-boosted CPT |
| **Temporal Arrivals** | Time-rescaled Non-Homogeneous Poisson Process (NHPP) driven by `day_of_week × hour_of_day` + resolution quantization | `TemporalModel` | Class-stratified Hawkes self-exciting process / renewal overlay |
| **Account Population** | Sublinear Heaps' scaling (`β = 0.85`) + dormant account pool + hierarchical class → attributes | `AccountPopulationModel` | Entity-clustered multi-account ownership (`Entity ID` graph) |
| **Counterparty Selection** | Three-outcome mixture: format-conditioned self-loop → sticky repeat address book → bank-routed degree-weighted attachment | `CounterpartyModel` | Reciprocity-boosted triadic closure + dynamic balance constraints |

---

## 2. Variable Group Modelling Decisions

### 2.1 Amounts (`amount_sent` & Two-Leg `amount_received`)

* **Measured Findings (`docs/PROFILE_FINDINGS.md` #1–#3):**
  1. **Bimodal upper tails across strata:** `USD|Credit Card` (`n = 506,445`, `log_mean = 6.3791`, `log_std = 2.1825`, `log_skew = -0.3194`, `Hill α = 19.77`) has a light, bounded upper tail (`p99 = 10.21` ≈ `$27k`), whereas `USD|Cheque` (`Hill α = 0.7811`), `USD|ACH` (`0.8086`), `USD|Cash` (`1.0398`), `USD|Reinvestment` (`1.1123`), and `BTC|Bitcoin` (`0.8037`) exhibit heavy upper tails (`p99` up to `log = 15.93` ≈ `$8.3M`).
  2. **Zero-inflation & rounding:** `zero_rate = 0.000%` (`min = 0.01` across all major strata), and whole-unit rounding is cent-uniform (`frac_whole_unit = 0.99%–1.71%` for 2-decimal fiats; `0.26%` for 8-decimal `BTC`).
  3. **Two-leg exact equality:** `98.5774%` of normal transactions use identical currencies on both legs, and **100.0000%** of those have `amount_sent.minor_units == amount_received.minor_units`.

#### Model Comparison

| Criterion | Stratified Empirical Inverse-CDF + Log Jitter (**v1 Recommended**) | Kernel Density Estimation (KDE) | Parametric Mixture (Log-Normal + Pareto Tail) |
|---|---|---|---|
| **Bimodal tail fidelity** | Directly interpolates the 13-point R Type 7 log-quantile grid (`p0..p100`) per `(currency, payment_format)`, reproducing both light Credit Card tails and heavy Cheque/ACH/BTC tails without manual threshold tuning | Gaussian KDE oversmooths steep tail breaks and leaks probability mass above `log_max` | Requires fragile threshold ($u$) and tail-index estimation per stratum; unstable on small or skewed strata |
| **Avoiding exact replay (`D17`)** | Draws $u \sim \text{Uniform}(0, 1)$, interpolates log-amount $y(u)$ between adjacent quantile knots $[q_k, q_{k+1}]$, and adds bounded uniform jitter $\epsilon \sim \text{Uniform}(-\delta_k, +\delta_k)$ (clamped to `[log_min, log_max]`) so exact training amounts are never replayed | Continuous density avoids exact replay | Continuous density avoids exact replay |
| **Zero-inflation & rounding** | Explicit Bernoulli gate `u_zero < zero_rate` emits `0`; positive values map to $m = \text{round}(\exp(y) \cdot 10^e)$, snap to `10^e`, `10·10^e`, `100·10^e`, or `1000·10^e` matching empirical `rounding` rates, and clamp `m >= 1` when `zero_rate == 0` | Requires boundary reflection at `0` plus post-hoc rounding | Requires zero-inflation gate plus post-hoc rounding |
| **Sparse stratum fallback** | Hierarchical backoff: uses `(currency, payment_format)` when `positive_count >= min_stratum_size` (`30`), else falls back to `currency` marginal grid | Bandwidth selection fails or overfits when `n < 30` | MLE tail index diverges on small sample sizes |
| **Complexity & determinism** | $O(1)$ lookup over 13 knots + 3 `Philox` uniform draws; zero floating-point drift | $O(\text{grid})$ setup or $O(n)$ sampling | Numerical root-finding / Newton inversion per draw |

* **Expected Failure Mode:** Piecewise-linear interpolation between `p99` and `p99.9` / `p100` approximates extreme tail curvature linearly in log space, and uniform jitter slightly smooths sharp multi-modal spikes inside wide inter-quantile bins.
* **Trait Boundary (`styx-generator`):**
  ```rust
  pub trait AmountModel: Send + Sync {
      fn sample_sent_minor(
          &self,
          currency: &CurrencyCode,
          format: &PaymentFormat,
          rng: &mut PhiloxRng,
      ) -> i64;
  }

  pub trait FxModel: Send + Sync {
      fn sample_received(
          &self,
          sent: Money,
          currency_received: &CurrencyCode,
          rng: &mut PhiloxRng,
      ) -> Money;
  }

```

---

### 2.2 Categorical Variables (`payment_format`, `currency_sent`, `currency_received`, `destination_bank`)

* **Measured Findings (`docs/PROFILE_FINDINGS.md` #3, #4, #9):**
* 7 payment formats (`Cheque` `36.74%`, `Credit Card` `26.08%`, `ACH` `11.75%`, `Cash` `9.67%`, `Reinvestment` `9.48%`, `Wire` `3.39%`, `Bitcoin` `2.88%`) and 15 currencies (`USD` `37.32%`, `EUR` `23.00%`, ..., `BTC` `2.88%`).
* `30,528` source banks (`15,850` destination banks; `281,474` sparse directed bank pairs), `same_bank_rate = 13.6237%`, and `99.9984%` single-bank account binding.



#### Model Comparison

| Criterion | Empirical Bayes / Dirichlet-Smoothed CPT + Hierarchical Backoff (**v1 Recommended**) | Raw Unsmoothed Empirical CPT | Dense Laplace (+1) Smoothed CPT |
| --- | --- | --- | --- |
| **Sparse bank transitions (`30.5k` banks)** | Decomposes `destination_bank | source_bank` into same-bank Bernoulli $p_{\text{same}}(b)$ plus Dirichlet-smoothed cross-bank routing: with prob $\frac{c(b)}{c(b) + \alpha_{\text{bank}}}$, sample from empirical transitions of bank $b$; with prob $\frac{\alpha_{\text{bank}}}{c(b) + \alpha_{\text{bank}}}$, back off to global destination bank marginal $P_{\text{global}}(d)$ ($\alpha_{\text{bank}} = 5.0$) | Low-activity banks are trapped in deterministic 1-edge loops; banks with `0` outgoing rows have undefined distribution | Adding `1` across `30,528` banks injects `30,528` pseudo-counts per row, destroying empirical bank affinity (`c(b) ~ 5`) |
| **Format & currency tables** | Exact Vose alias / CDF tables for $P(\text{format} \mid \text{account})$, $P(\text{currency\_sent} \mid \text{format})$, and $P(\text{currency\_received} \mid \text{currency\_sent})$ with Dirichlet smoothing ($\alpha_{\text{cat}} = 1.0$) | Zero-probability cells for rare currency-format combinations | Pulls rare currencies (`ILS`, `SAR`) artificially toward uniform |
| **Memory & runtime** | Sparse per-bank transition vectors (~5 MB total); $O(1)$ alias sampling | ~5 MB; $O(1)$ sampling | Dense $30\text{k} \times 30\text{k}$ matrix (~7.2 GB — exceeds RAM budget) |

* **Expected Failure Mode:** Dirichlet backoff to $P_{\text{global}}(d)$ ignores geographic/correspondent-bank clustering when routing unseen destination banks for low-volume source banks.
* **Trait Boundary (`styx-generator`):**
```rust
pub trait CategoricalModel: Send + Sync {
    fn sample_payment_format(&self, account: &AccountProfileState, rng: &mut PhiloxRng) -> PaymentFormat;
    fn sample_currency_sent(&self, format: &PaymentFormat, account: &AccountProfileState, rng: &mut PhiloxRng) -> CurrencyCode;
    fn sample_currency_received(&self, currency_sent: &CurrencyCode, rng: &mut PhiloxRng) -> CurrencyCode;
    fn sample_destination_bank(&self, source_bank: BankId, rng: &mut PhiloxRng) -> BankId;
}

```



---

### 2.3 Temporal Process (Event Timestamps & Burstiness)

* **Measured Findings (`docs/PROFILE_FINDINGS.md` #8 & `docs/PROFILE_SPEC.md` 5.3):**
* Source resolution is `Minute` (`epoch_secs % 60 == 0`) over `18` days (`365` hours, `1,509,480` seconds).
* Global inter-arrivals are dominated by `0s` minute-bucket ties (`zero_dt_rate = 99.708%`, `mean = 0.2975s`, `B = 0.9825`).
* Within-sender inter-arrivals vary sharply by activity class: `Class 0` (`1..=2` txs) has `B = -0.7936` (median `604,260s`), whereas `Class 4` (`34..=169,513` txs) has `B = +0.3929` (median `720s`).



#### Model Comparison

| Criterion | Time-Rescaled Non-Homogeneous Poisson Process (NHPP) (**v1 Recommended**) | Independent Per-Account Renewal Processes (Gamma / Weibull) |
| --- | --- | --- |
| **Macro diurnal & weekly rhythm** | **Exact match** to empirical `day_of_week × hour_of_day` intensity profile; produces exact target transaction count $N_{\text{target}}$ over $[T_{\text{start}}, T_{\text{end}}]$ via inverse cumulative hazard $\Lambda^{-1}(E_i)$ | Aggregating 515k independent renewal clocks drifts from hourly/daily peaks unless modulated by an external thinning envelope |
| **Streaming order (`INV-S3`) & complexity** | Generates events **already sorted in non-decreasing timestamp order** in $O(N)$ time and $O(1)$ clock memory | Requires a 515k-node min-heap priority queue ($O(N \log V)$ heap churn) |
| **Resolution alignment (`INV-T2`)** | Quantizes continuous NHPP event times via `t_aligned = t - (t % step_secs)` (`60s` for `Minute`, `1s` for `Second`) so synthetic timestamps never invent sub-resolution precision | Same quantization required |
| **What it loses (explicit trade-off)** | Global Poisson arrivals produce memoryless exponential inter-arrivals per actor conditional on $\lambda_u$, understating `Class 4` sender burstiness ($B = 0.3929 \rightarrow B \approx 0$) | Loses exact macro hourly/daily volume envelope and exact $N_{\text{target}}$ termination without rejection thinning |

* **Expected Failure Mode:** `Class 4` hub accounts will exhibit Poisson-like inter-arrival dispersion ($B \approx 0$) rather than clustered bursts ($B = 0.3929$), and global `zero_dt_rate` will scale proportionally with arrival density $N / \text{span}$.
* **Trait Boundary (`styx-generator`):**
```rust
pub trait TemporalModel: Send + Sync {
    fn total_events(&self) -> u64;
    fn next_timestamp(&mut self, rng: &mut PhiloxRng) -> Option<SimTimestamp>;
}

```



---

### 2.4 Account Population & Scaling Rule

* **Measured Findings (`docs/PROFILE_FINDINGS.md` #7–#9):**
* Reference dataset: $N_{\text{ref}} = 5{,}073{,}168$ normal transactions across $V_{\text{active,ref}} = 515{,}011$ active accounts (`9.85` tx/account), plus $V_{\text{dormant,ref}} = 3{,}501$ registered dormant accounts (`0.68%` dormant ratio).
* `99.9984%` single-bank binding (`home_bank` is effectively static); 5 quantile activity classes (`cutpoints = [2, 4, 13, 33]`) where `Class 4` (`19.61%` of accounts) drives `65.15%` of transaction participations.



#### Model Comparison

| Criterion | Sublinear Heaps' Population Scaling + Hierarchical Class Assignment (**v1 Recommended**) | Linear Proportional Scaling ($V \propto N$) | Fixed Reference Population ($V = V_{\text{ref}}$) |
| --- | --- | --- | --- |
| **Population sizing formula** | $V_{\text{active}}(N) = \max\!\left(2,\; \text{round}\!\left(V_{\text{active,ref}} \cdot (N / N_{\text{ref}})^\beta\right)\right)$ with default $\beta = 0.85$ (configurable $\beta \in (0, 1]$), plus $V_{\text{dormant}}(N) = \text{round}(\rho_{\text{dormant}} \cdot V_{\text{active}}(N))$ ($\rho_{\text{dormant}} = 3501 / 515011 \approx 0.0068$) | $V_{\text{active}}(N) = \text{round}(V_{\text{active,ref}} \cdot (N / N_{\text{ref}}))$ | $V_{\text{active}}(N) = 515{,}011$ regardless of $N$ |
| **Behavior across scales ($100\text{k}$ CI vs $5.07\text{M}$ full)** | At $N = N_{\text{ref}}$, reproduces $V_{\text{active}} = 515{,}011$ and $V_{\text{dormant}} = 3{,}501$ **identically**. At smaller $N = 100\text{k}$, mints `~17,770` active accounts (`~5.6` tx/account), preserving graph connectivity and repeated-counterparty structure | At $N = 100\text{k}$, mints `10,151` accounts; at $N = 10\text{k}$, fragments into isolated pairs | At $N = 100\text{k}$, `80%+` of accounts receive `0` transactions; at $N = 50\text{M}$, degree explodes `10x` |
| **Hierarchical attribute sampling** | 1. Sample `activity_class` $c \in \{0..K'-1\}$ from empirical `account_share`<br>

<br>2. Sample `activity_rate` $\lambda_a$ from empirical class `total_tx_count` distribution (Pareto/quantile draw within `[min_count, max_count]`)<br>

<br>3. Sample static `home_bank` from `source_bank` marginal<br>

<br>4. Sample `preferred_format` and `preferred_currency` | Same hierarchical sampling | Same hierarchical sampling |

* **Expected Failure Mode:** Sublinear scaling ($\beta = 0.85$) slightly compresses the extreme upper tail of `Class 4` account degrees (`max = 169,513`) on smaller-than-reference runs, and static `home_bank` assignment yields `0%` multi-bank accounts (vs. `0.0016%` in HI-Small).
* **Trait Boundary (`styx-generator`):**
```rust
pub trait AccountPopulationModel: Send + Sync {
    fn mint_population(&self, target_tx_count: u64, rng: &mut PhiloxRng) -> MintedPopulation;
}

```



---

### 2.5 Counterparty Selection & Graph Topology

* **Measured Findings (`docs/PROFILE_FINDINGS.md` #4–#7):**
* `self_loop_rate = 11.6535%` (driven heavily by `Reinvestment`), `repeated_counterparty_rate = 80.0533%`, `edge_reciprocity = 1.0951%`, and giant WCC fraction = `72.04%` (`371,017 / 515,011` nodes).



#### Model Comparison

| Criterion | Three-Outcome Mixture: Self-Loop → Sticky Repeat Book → Bank-Routed Degree Attachment (**v1 Recommended**) | Uniform Random Counterparty Selection | Static Configuration Model (Pre-Wired Stubs) |
| --- | --- | --- | --- |
| **Self-loop fidelity (`11.65%`)** | **Step 1:** With format-conditioned probability $p_{\text{self}}(\text{fmt})$ (calibrated from empirical self-loop rate per format, e.g., `~1.0` for `Reinvestment`, near `0` for `Wire`), set `dst = src` | Produces `~1/V ≈ 0.0002%` self-loops (misses `11.65%` by 4 orders of magnitude) | Hard to condition on dynamic transaction format |
| **Repeated-pair fidelity (`80.05%`)** | **Step 2:** For non-self transactions, if account $u$ has non-empty address book $B_u$, reuse an existing neighbor $v \in B_u$ with probability $p_{\text{repeat}}(c) = \frac{ | B_u | }{ |
| **Bank & hub topology (`72.04%` giant WCC)** | **Step 3:** On new-counterparty discovery ($1 - p_{\text{repeat}}$), sample `destination_bank` $d \sim \hat{P}(d \mid \text{home\_bank}(u))$ and select target account $v$ within bank $d$ proportional to empirical in-degree attraction weight $(w_{\text{in}}(v) + \delta)^\gamma$ | Produces Erdős–Rényi uniform degrees and ignores bank transition matrix | Requires materializing full multigraph in RAM before streaming |
| **Bounded memory** | Caps each account's tracked address book at `max_address_book = 64` neighbors (LRU/frequency eviction $\rightarrow$ `<= 130 MB` for 515k accounts) | $O(1)$ memory | $O( |

* **Expected Failure Mode:** Capping `max_address_book = 64` limits the maximum distinct out-counterparty degree of super-hubs, and omitting an explicit reverse-edge boost leaves `edge_reciprocity` slightly below the empirical `1.0951%`.
* **Trait Boundary (`styx-generator`):**
```rust
pub trait CounterpartyModel: Send + Sync {
    fn select_counterparty(
        &mut self,
        source: AccountId,
        source_bank: BankId,
        activity_class: u8,
        format: &PaymentFormat,
        rng: &mut PhiloxRng,
    ) -> (BankId, AccountId);
}

```



---

## 3. Joint Dependency Factorization Chain $P(X_t)$

For each generated normal transaction $X_t = (\text{ts}_t, u, b_u, \text{fmt}, c_s, c_r, b_v, v, m_s, m_r)$ at sequence index $t$:

$$P(X_t) = \underbrace{P(\text{ts}_t \mid \text{ts}_{t-1}, \text{NHPP})}_{\text{1. Temporal Clock}} \cdot \underbrace{P(u \mid \lambda_u)}_{\text{2. Source Account}} \cdot \underbrace{P(\text{fmt} \mid \text{class}(u), \text{pref\_fmt}(u))}_{\text{3. Payment Format}} \cdot \underbrace{P(c_s \mid \text{fmt}, \text{pref\_curr}(u))}_{\text{4. Currency Sent}} \cdot \underbrace{P(c_r \mid c_s)}_{\text{5. Currency Received}}$$

$$\times \underbrace{P(\text{self} \mid \text{fmt}) \cdot P(b_v, v \mid u, b_u, \text{self}, \mathcal{H}_{t-1})}_{\text{6. Counterparty \& Dest Bank}} \cdot \underbrace{P(m_s \mid c_s, \text{fmt})}_{\text{7. Amount Sent}} \cdot \underbrace{P(m_r \mid m_s, c_s, c_r)}_{\text{8. Two-Leg FX / Equality}}$$

where $\mathcal{H}_{t-1}$ denotes the bounded per-account counterparty address-book state accumulated over steps $1 \dots t-1$.

### 3.1 Preserved vs. Knowingly Dropped Dependencies in v1

* **Preserved in v1:**
1. Macro diurnal (`hour_of_day`) and weekly (`day_of_week`) arrival intensity and exact `TimeResolution` alignment (`INV-T2`).
2. Account activity-class skew (`Class 0..4` volume shares) and static account-to-bank binding (`b_u = home_bank(u)`).
3. Account preference alignment (`pref_fmt(u)`, `pref_curr(u)`) and format-currency coupling (`Bitcoin` $\leftrightarrow$ `BTC`).
4. Format-conditioned self-loops (`Reinvestment`), `80.05%` repeated-counterparty stickiness, and Dirichlet-smoothed bank-to-bank routing (`13.62%` same-bank concentration).
5. Stratum-specific `(currency, payment_format)` amount distributions (bounded Credit Card vs. heavy-tailed Cheque/ACH/BTC) and `100%` exact minor-unit equality on same-currency transactions.


* **Knowingly Dropped in v1 (Deferred to v2):**
1. **Amount $\perp$ Running Account Balance / Pair History:** Accounts are stateless with respect to ledger balance; $m_s$ depends on $(c_s, \text{fmt})$ rather than cumulative cash inflows or $(u, v)$ history.
2. **Intra-Account Self-Exciting Burstiness:** Conditional on $\lambda_u$, source account arrivals follow an NHPP thinning process rather than a Hawkes cluster process.
3. **Explicit Reciprocal Edge Reinforcement:** Seeing $(u \to v)$ does not temporarily increase the probability of $(v \to u)$ beyond random/bank collisions.
4. **Multi-Bank Accounts (`0.0016%`):** Synthetic accounts keep a single immutable `home_bank`.



---

## 4. Explicit List of Known v1 Deviations (Phase 8 Validation Expectations)

When Phase 8 (`styx-validation`) compares v1 synthetic output against `output/profiles/ibm_aml_hi_small/normal/profile.json`, the following **5 deviations are expected by design** and should be documented as known v1 behavior rather than implementation bugs:

1. **Lower Activity-Class 4 Sender Burstiness ($B \approx 0.0$ vs. Empirical $B = 0.3929$):**
Because v1 selects source accounts proportionally to static weights $\lambda_u$ on an NHPP clock, per-account inter-arrival times are approximately exponential ($B \approx 0$) rather than clustered ($B = 0.3929$). *(Upgrade path: Hawkes / Weibull renewal `TemporalModel` in v2.)*
2. **Scale-Dependent Global Inter-Arrival `zero_dt_rate` When $N \ne N_{\text{ref}}$:**
In minute-resolution simulation (`step = 60s`), the fraction of consecutive events sharing a minute bucket depends directly on arrival rate $\lambda(t) \cdot 60\text{s}$. Runs with $N = 100\text{k}$ (`~3.8 tx/min`) will naturally exhibit lower `zero_dt_rate` than the $5.07\text{M}$ reference (`~196 tx/min`), whereas full-scale runs ($N = 5.07\text{M}$) will match closely.
3. **Edge Reciprocity Undershoot (~0.2%–0.6% vs. Empirical `1.0951%`):**
Without an explicit reverse-edge boost in `CounterpartyModel`, reciprocal pairs arise only through shared-bank preferential attachment collisions. *(Upgrade path: add a `reciprocity_boost` parameter to `CounterpartyModel` in v2.)*
4. **Upper-Tail Truncation of Super-Hub Unique Counterparty Degree (`max_address_book = 64`):**
Capping tracked neighbors per account at `64` keeps memory strictly bounded (`<= 130 MB`), which truncates the extreme right tail of `unique_out` degree (`max > 64`) while preserving `tx_out` total degree and overall `repeated_counterparty_rate` (`80.05%`).
5. **Small Non-Zero Amount KS Distance ($D \approx 0.005\text{–}0.025$ vs. $D = 0.000$):**
Piecewise-linear quantile interpolation plus log-space jitter intentionally prevents exact replay of training amounts (`D17` privacy/novelty guarantee), producing a small, bounded KS distance rather than zero.

```


---

