# STYX PROTOCOL — IBM AML HI-Small Statistical Profile Findings (Gate 4)

**Reference Artifact:** `output/profiles/ibm_aml_hi_small/normal/profile.json`
**Content Hash (`profile_content_hash`):** `22156be465d6b67b52d1fdece7431916a435747df862bd39c0635abddcb64e56`
**Cross-Check Verification:** `python/analysis/01_profile_crosscheck.ipynb` -> `python/analysis/out/profile_crosscheck.json`

## Key Empirical Observations Driving Phase 5 Generator Design

1. **Severe Class Imbalance & Unpatterned Background Fraud (D08):**
   Out of `5,078,345` valid transactions, `5,073,168` (`99.8981%`) are normal and `5,177` (`0.1019%`) are laundering. `HI-Small_patterns.txt` accounts for `370` structured attempts (`3,209` rows across 8 typology families), while `1,968` laundering rows lie outside explicit pattern blocks. Phase 5 must fit strictly on the `5.07M` normal rows, while Phase 10 must support both structured multi-hop typologies and isolated/opportunistic laundering injections.
2. **High Self-Loop Prevalence (`11.65%`):**
   Nearly 1 in 8 normal transactions (`self_loop_rate = 0.1165`) has `source_account == destination_account` (predominantly `Reinvestment` transactions). Phase 5 counterparty selection must explicitly model a per-account / per-format self-loop probability rather than forcing `destination_account != source_account`.
3. **Strong Repeated-Counterparty Stickiness (`80.05%`):**
   Across `5,073,168` normal edges, only `1,011,928` directed `(source_account, destination_account)` pairs are unique (`repeated_counterparty_rate = 0.8005`). Phase 5 cannot sample counterparties uniformly at random from the active population; it requires a preferential/sticky counterparty book (Dirichlet-multinomial / Chinese Restaurant Process style reuse) per account.
4. **Low Directed Reciprocity (`1.10%` Edge Reciprocity):**
   Only `1.10%` of non-self directed edges `(u, v)` have a reverse edge `(v, u)`, indicating strongly asymmetric payer-to-payee flows rather than symmetric bidirectional transfers.
5. **Single Giant Weakly Connected Component (`72.04%` of Active Nodes) + Dormant Accounts:**
   The `515,011` active normal accounts form `114,834` weakly connected components, with `371,017` nodes (`72.04%`) connected in a single giant component and `3,501` dormant accounts (`0` transactions) in `HI-Small_accounts.csv`. Phase 5 population initialization should preserve inactive/dormant accounts and calibrate counterparty attachment to avoid fragmenting the graph into isolated stars.
6. **Heavy-Tailed Log-Space Amounts & Currency-Format Stratification:**
   Amounts span multiple orders of magnitude across 15 currencies (including 2-decimal `JPY` and 8-decimal `BTC`) with distinct location/scale per `(currency, payment_format)` stratum and negligible zero-amount inflation (`min = 0.01`). Phase 5 must sample amounts conditionally on `(currency, payment_format)` in log space with empirical tail/quantile fidelity and currency-level fallback for sparse strata.
7. **Steep Activity-Class Skew (`cutpoints = [2, 4, 13, 33]`):**
   Half of all active accounts participate in `<= 4` total transactions (`cutpoints = [2, 4, 13, 33]` across 5 quantile classes), while the top quintile (`> 33` transactions) drives the vast majority of transaction volume and inter-arrival burstiness. Phase 5 must assign accounts to activity classes at initialization so high-frequency hubs emerge naturally.
8. **Bank Concentration & Multi-Bank Accounts (`8` out of `515,011`):**
   Virtually every account (`99.998%`) is bound to a single `home_bank` across `30,528` banks (`29,618+` active), justifying `Account.home_bank` as a static account property paired with Empirical Bayes / Dirichlet-smoothed bank-to-bank transition sampling (`alpha = 5.0`).