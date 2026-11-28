# STYX PROTOCOL — Project Status

## Phase Tracker

| Phase | Name | Status | Gate Tag | Notes |
|---|---|---|---|---|
| S | Environment Setup | **DONE** | — | V1, V2, V3, V7 passed; RTX 2050 `sm_86` cubin + `cudarc 0.19.10` verified |
| 1 | Repository Foundation & Governance | **IN PROGRESS** | — | P1.1 active; P1.2–P1.4 pending |
| 2 | Canonical Schema (`styx-core`) + Lean Starter | PENDING | — | |
| 3 | Dataset Acquisition & IBM Adapter (`styx-data`) | PENDING | — | |
| 4 | Statistical Profiler | PENDING | — | |
| 5 | Distribution & Account Models (`styx-generator` pt 1) | PENDING | — | |
| 6 | CPU Generator, RNG, Registry (`styx-generator` pt 2) | PENDING | — | |
| 7 | Export, Manifests, Invariant Checker, CLI | PENDING | — | |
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
- [ ] Install `just`, `cargo-deny`, `cargo-llvm-cov` (needed for P1.2)
- [ ] Install Lean 4 via `elan` (needed for P2.3)
- [ ] Verify `/usr/lib/wsl/lib` is persisted in `~/.bashrc` `LD_LIBRARY_PATH`
- [ ] Download IBM AML HI-Small dataset into `data/raw/` and record license in `docs/DATASET_LICENSE.md` (needed for Phase 3)

## Session Log

| Date | Prompt ID | Commit | Gate Result | Decisions Made | Surprises | Next Prompt |
|---|---|---|---|---|---|---|
| 2026-11-27 | P-S.1 | — | PASS | Env report script created; V1/V7 confirmed | `just`, `cargo-deny`, `elan`, `node` missing; WSL RAM 7.6 GiB | P-S.2 |
| 2026-11-27 | P-S.2 | — | PASS | D31: `nvcc 13.4` + driver `610.91` + `cudarc 0.19.10` (`nvrtc` feature needed for `Ptx` loader) | `cudarc 0.19.10` deprecated `memcpy_stod`/`dtov` in favor of `clone_htod`/`dtoh` | P1.1 |
| 2026-11-28 | P1.1 | pending | pending | D32: Apache-2.0 license; seeded D01–D32 | — | P1.2 |