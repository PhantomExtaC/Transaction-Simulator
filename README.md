# STYX PROTOCOL

A formally specified, statistically grounded synthetic financial transaction generation and fraud-injection system for Anti-Money Laundering (AML) research.

## Status

**Current Phase:** Phase 1 — Repository Foundation and Governance (`P1.1` in progress).
See [`docs/STATUS.md`](docs/STATUS.md) for the live tracker and [`docs/DECISIONS.md`](docs/DECISIONS.md) for Architecture Decision Records (ADRs).

## Architecture Overview

- **`rust/`** — 10-crate Cargo workspace (edition 2024): core schema, dataset adapters, statistical profiler, hierarchical CPU generator, fraud injection engine, typology KB, streaming, Axum API, validation suite, CLI, and optional CUDA backend.
- **`formal/`** — Lean 4 formal specification of structural invariants and conformance checker (no runtime link from Rust).
- **`cuda/`** — Optional `sm_86` CUDA kernels (`cudarc`, Philox4x32-10); CPU is always the reference oracle.
- **`typologies/`** — Versioned, typed YAML knowledge base of AML typologies, indicators, sources, and scenario templates.
- **`fixtures/`** — Cross-language JSON fixtures evaluated by both Rust and Lean.
- **`configs/`** — Schema-validated TOML adapter and simulation configurations.
- **`python/`** — Independent statistical cross-checks, plots, and downstream AML detector baselines.
- **`dashboard/`** — Researcher & model-view UI (Vite + React + TypeScript, Phase 12).
- **`docs/`** — Specifications, ADRs, environment reports, and validation plans.

## Quickstart (Placeholder — Activated at Milestone 1 / Phase 7)

```bash
# 1. Inspect & convert raw dataset via adapter config
# styx adapt convert --config configs/adapters/ibm_aml_hi_small.toml

# 2. Profile non-laundering population
# styx profile run --config configs/profile.toml

# 3. Generate deterministic synthetic dataset + manifest
# styx generate --config configs/sim_default.toml

# 4. Verify hashes and structural invariants
# styx verify output/run_01 && styx check output/run_01