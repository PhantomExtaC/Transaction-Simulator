# STYX PROTOCOL — Architecture Decision Records (ADRs)

Format: **ID | Date | Context | Decision | Consequences**

---

## Core Locked Decisions (D01–D30)

| ID | Date | Context | Decision | Consequences |
|---|---|---|---|---|
| **D01** | 2026-11-27 | Independent row sampling breaks account history and graph topology. | Hierarchical generator: Population → Account → Transaction → Scenario → Stream. | Requires stateful account registry; preserves account coherence. |
| **D02** | 2026-11-27 | Typologies, indicators, patterns, rules, and sources form a relational graph. | Typology KB stored as versioned, typed YAML knowledge graph in git. | Diffable, reviewable via PRs; no external graph DB required initially. |
| **D03** | 2026-11-27 | Thread-count independence and CPU/GPU parity require stateless RNG. | Three independent RNG domains (Population, Behaviour, Scenario) implemented as counter-based `Philox4x32-10` keyed by `hash(master_seed, domain, substream)`. | Bit-identical CPU/GPU streams possible; must implement and verify Philox against Random123 KATs. |
| **D04** | 2026-11-27 | Formal verification should not bloat or couple the Rust runtime. | Lean 4 specifies; Rust implements; no runtime link. Bridge via JSON fixtures evaluated by both. | Clean Rust binary; requires maintaining cross-language fixture conformance in CI. |
| **D05** | 2026-11-27 | Target leakage between features and labels invalidates AML benchmarks. | Model features and simulation ground truth are separate Rust types in separate modules; model-facing export/stream code compiles without access to truth types. | Target leakage becomes a compile-time error rather than a convention. |
| **D06** | 2026-11-27 | Floating-point money breaks equality, hashing, and CPU/GPU parity. | Money is `i64` minor units + currency code table with per-currency exponent; overflow-checked arithmetic. | Exact decimal arithmetic; adapters must parse decimal strings without passing through `f64`. |
| **D07** | 2026-11-27 | Cross-currency payments have distinct sent and received amounts/currencies. | Canonical transaction has two legs: `amount_sent` and `amount_received`. | Accurately models IBM AML schema and FX legs. |
| **D08** | 2026-11-27 | Training normal baseline on mixed data double-counts laundering upon injection. | Population model is learned from non-laundering rows only; laundering rows are profiled separately for typology calibration only. | Clean normal baseline; enables controlled prevalence sweeps. |
| **D09** | 2026-11-27 | At $N \ge 10^5$, hypothesis test p-values reject trivial differences. | Validation reports effect sizes (KS $D$, Wasserstein, JSD, Cramér's $V$) with bootstrap CIs; p-values are informational only, never pass/fail. | Statistically honest fidelity reporting. |
| **D10** | 2026-11-27 | Post-hoc threshold tuning undermines scientific validity. | Pre-register and commit numeric validation thresholds before running fidelity v1. | Prevents threshold-shopping; strengthens paper methodology. |
| **D11** | 2026-11-27 | Fresh-only fraud accounts or distinct IDs create trivial detector shortcuts. | Structural leakage controls: configurable participant policy (`existing`/`fresh`/`mixed`), unified ID minting, shared simulation clock. | Reduces artificial separability; verified via adversarial test (D29). |
| **D12** | 2026-11-27 | `HashMap` iteration and thread scheduling break byte-level reproducibility. | Deterministic containers only (`BTreeMap`/`IndexMap`/sorted `Vec`) in generation paths; parallel work partitioned by counter ranges and merged in fixed order. | Identical output across 1 or $N$ threads. |
| **D13** | 2026-11-27 | Research artifacts must be typed, compact, and tamper-evident. | Export as Parquet (separate features and truth files), optional CSV, plus `simulation_manifest.json` with SHA-256 of every artifact. | Publication-grade provenance and fast columnar I/O. |
| **D14** | 2026-11-27 | Real bank IDs pose the same re-identification/leakage risk as account IDs. | Banks use synthetic `BankId`s; private source mapping kept only during profiling, never exported. | Zero original ID leakage. |
| **D15** | 2026-11-27 | Batch generation and real-time replay must produce identical data. | Simulation uses an event-time clock with a separate wall-clock speed factor for streaming. | 18 simulated days generate in seconds or replay live identically. |
| **D16** | 2026-11-27 | Real-time transaction stream is one-way; control is request/response. | Axum 0.8 (`/{id}` syntax), SSE as primary stream transport (WebSocket optional later), simulation-scoped routes (`/simulations/{id}/...`). | Simpler auto-reconnecting clients; native multi-simulation support. |
| **D17** | 2026-11-27 | API boundary must mirror compile-time feature/truth separation (D05). | Two stream endpoints: model-facing (features only) and research-facing (features + truth, disabled by default unless configured). | Prevents accidental ground-truth exposure to models. |
| **D18** | 2026-11-27 | Shipping millions of rows to the browser stalls the UI. | Dashboard uses Vite + React + TypeScript, `uPlot`, `sigma.js` + `graphology`, with server-side aggregation/downsampling. | Smooth UI under high event throughput. |
| **D19** | 2026-11-27 | Profiles are versioned scientific inputs to generation. | Profile artifact = versioned `profile.json` + Parquet sidecars, stamped with dataset SHA-256 and profiler version. | Hashable, diffable, reproducible inputs. |
| **D20** | 2026-11-27 | Toolkit-newer-than-driver causes PTX JIT failures; GPU must not silently diverge. | Embed precompiled `sm_86` cubin (+ PTX fallback); pin toolkit $\le$ driver; CPU path is the reference oracle. | Predictable GPU execution and verifiable parity. |
| **D21** | 2026-11-27 | Unit tests alone can miss subtle aggregation bugs. | Rust is the source of truth for profiles; Python notebook independently recomputes a subset as cross-check. | High confidence in statistical correctness. |
| **D22** | 2026-11-27 | ~0.1% laundering prevalence makes accuracy and ROC-AUC misleading. | Downstream AML evaluation uses PR-AUC, recall@k, precision@k, and minority-class F1 with temporal splits. | Meaningful evaluation under extreme class imbalance. |
| **D23** | 2026-11-27 | Milestone 1 needs a runnable entry point before the API exists. | Add `styx-cli` as the 10th workspace crate. | Clean CLI pipeline for adapt, profile, generate, check, verify, validate. |
| **D24** | 2026-11-27 | Exact-duplicate checks alone miss near-copy memorization. | Privacy checks include Distance-to-Closest-Record (DCR) on hashed/quantized joint keys, exact duplicates, ID collisions, and rare-combination exposure. | Stronger privacy validation against holdout baseline. |
| **D25** | 2026-11-27 | IBM AML HI-Small is itself synthetic and has specific license terms. | Frame claims as "fidelity to the IBM reference", not real-world finance; audit dataset license before publishing derived data. | Scientifically defensible paper claims; legal compliance. |
| **D26** | 2026-11-27 | Hardcoding typologies in Rust limits research extensibility. | Typology scenarios are declarative YAML templates composed from structural primitives (chain, fan-out, fan-in, cycle, bipartite, gather-scatter, scatter-gather, stack, burst). | Adding a typology requires YAML, not Rust code. |
| **D27** | 2026-11-27 | Simulation configs must be human-editable and deterministically hashable. | Configuration in TOML, schema-validated, with canonical hash recorded in manifest. | Easy authoring and exact reproducibility. |
| **D28** | 2026-11-27 | Floating toolchains and unvetted crates degrade reproducibility. | Pin `rust-toolchain.toml`, commit `Cargo.lock`, pin `lean-toolchain`, use `just` and `cargo-deny`. | Deterministic builds and strict license/advisory hygiene. |
| **D29** | 2026-11-27 | Subtle ID/time/rounding artifacts can leak fraud status. | Run adversarial leakage test: features-only classifier must not separate injected vs normal beyond typology-implied structure. | Empirical safeguard against structural leakage. |
| **D30** | 2026-11-27 | Fixed 0.1% prevalence restricts detector sensitivity studies. | Support configurable prevalence sweeps (e.g., 0.01%–5%) without altering normal volume. | Enables controlled prevalence experiments. |

---

## Phase S & Phase 1 Decisions (D31–D32)

| ID | Date | Context | Decision | Consequences |
|---|---|---|---|---|
| **D31** | 2026-11-27 | **CUDA toolchain (V1/V2/V3 gate):** Verified on RTX 2050 (4 GB, `sm_86`) in WSL2 Ubuntu 24.04 with Windows driver `610.91`. | Pin CUDA Toolkit `13.4` (`nvcc 13.4.92`, `-arch=sm_86 -cubin`) and `cudarc = "0.19.10"` with `default-features = false, features = ["std", "driver", "nvrtc", "dynamic-loading", "cuda-13040"]`. Require `/usr/lib/wsl/lib` in `LD_LIBRARY_PATH` at runtime. | Stage 1 (C++/CUDA) and Stage 2 (Rust + `cudarc` loading `sm_86` cubin) passed bit-exact on RTX 2050. Note: `nvrtc` feature is enabled only to expose `cudarc::nvrtc::Ptx` for `.cubin` loading; kernels are still precompiled. Use `clone_htod`/`clone_dtoh` (replacing deprecated `memcpy_stod`/`dtov`). |
| **D32** | 2026-11-28 | **Repository license:** Needed an OSI-approved license suitable for open academic/research software with patent protection. | License the repository under **Apache License, Version 2.0** (`Apache-2.0`). | Explicit patent grant and permissive research/commercial reuse; `cargo-deny` will enforce compatible dependency licenses in P1.2. |