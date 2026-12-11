# STYX PROTOCOL — Project Status

## Phase Tracker

| Phase | Name | Status | Gate Tag | Notes |
|---|---|---|---|---|
| S | Environment Setup | **DONE** | — | V1, V2, V3, V7 passed; RTX 2050 `sm_86` cubin + `cudarc 0.19.10` verified |
| 1 | Repository Foundation & Governance | **DONE** | — | P1.1 active; P1.2–P1.4 pending |
| 2 | Canonical Schema (`styx-core`) + Lean Starter | **DONE** | — | |
| 3 | Dataset Acquisition & IBM Adapter (`styx-data`) | **DONE** | — | |
| 4 | Statistical Profiler | **DONE** | Normal baseline (5,073,168 rows; hash 22156be4...) & isolated laundering profile (5,177 rows; 370 pattern attempts) generated with 6 Parquet sidecars; all 22 Python/Rust cross-checks passed | |
| 5 | Distribution & Account Models (`styx-generator` pt 1) | **DONE** | — | |
| 6 | CPU Generator, RNG, Registry (`styx-generator` pt 2) | **DONE** | — | |
| 7 | Export, Manifests, Invariant Checker, CLI | **DONE** | — | |
| 8 | Validation v1 & **Milestone 1 Gate** | PENDING | — | |
| 9 | Typology Knowledge Base (`styx-typologies`) | PENDING | — | |
| 10 | Fraud Injection Engine (`styx-fraud`) & **Milestone 2** | PENDING | — | |
| 11 | Stream & API (`styx-stream`, `styx-api`) | PENDING | — | |
| 12 | Dashboard & **Milestone 3** | PENDING | — | |
| 13 | Lean Formal Specification (Full) | PENDING | — | |
| 14 | Conformance: Fixtures & Property Tests | PENDING | — | |
| 15 | CUDA Acceleration (`styx-gpu`) | PENDING | — | |
| 16 | Downstream AML Evaluation, Advanced Models, Paper | PENDING | — | |

## Environment Action Items (Before Later Phases)
- [o] Install `just`, `cargo-deny`, `cargo-llvm-cov` (needed for P1.2)
- [o] Install Lean 4 via `elan` (needed for P2.3)
- [o] Verify `/usr/lib/wsl/lib` is persisted in `~/.bashrc` `LD_LIBRARY_PATH`
- [o] Download IBM AML HI-Small dataset into `data/raw/` and record license in `docs/DATASET_LICENSE.md` (needed for Phase 3)
- [x] Run full statistical profiler on HI-Small and record findings in docs/PROFILE_FINDINGS.md

## Session Log

| Date | Prompt ID | Commit | Gate Result | Decisions Made | Surprises | Next Prompt |
|---|---|---|---|---|---|---|
| 2026-11-27 | P-S.1 | — | PASS | Env report script created; V1/V7 confirmed | `just`, `cargo-deny`, `elan`, `node` missing; WSL RAM 7.6 GiB | P-S.2 |
| 2026-11-27 | P-S.2 | — | PASS | D31: `nvcc 13.4` + driver `610.91` + `cudarc 0.19.10` (`nvrtc` feature needed for `Ptx` loader) | `cudarc 0.19.10` deprecated `memcpy_stod`/`dtov` in favor of `clone_htod`/`dtoh` | P1.1 |
| 2026-11-28 | P1.1 | pending | pending | D32: Apache-2.0 license; seeded D01–D32 | — | P1.2 |