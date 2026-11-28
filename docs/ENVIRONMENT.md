# STYX PROTOCOL — Environment Report

- **Generated (UTC):** 2026-11-27T16:25:01Z
- **Workspace:** `/home/meowthespammer/projects/AML-Sim-Engine`

## 1. System & WSL2

- **OS:** Ubuntu 24.04.5 LTS
- **Kernel:** Linux 6.18.58.1-microsoft-standard-WSL2 x86_64 GNU/Linux
- **WSL2 detected:** Yes (6.18.58.1-microsoft-standard-WSL2)
- **CPU cores:** 12
- **RAM:** Total: 7.6Gi | Used: 1.5Gi | Available: 6.1Gi
- **Swap:** Total: 2.0Gi | Used: 0B | Free: 2.0Gi
- **Disk (workspace):** Filesystem: /dev/sdd | Size: 1007G | Avail: 940G | Use%: 2%

## 2. Rust Toolchain

- **rustc:** rustc 1.100.0 (0ef1bc386 2026-11-09)
- **cargo:** cargo 1.100.0 (3acc79c0c 2026-11-05)
- **Active toolchain:** stable-x86_64-unknown-linux-gnu (default)
- **just:** MISSING: just
- **cargo-deny:** MISSING: cargo-deny
- **cargo-nextest:** cargo-nextest 0.9.152 (26ebeda79 2026-11-13)
release: 0.9.152
commit-hash: 26ebeda79b9ae1d008cf64ddb01984bcaa6e1239
commit-date: 2026-11-13
host: x86_64-unknown-linux-gnu
- **cargo-llvm-cov:** MISSING: cargo-llvm-cov

## 3. CUDA & GPU

- **nvidia-smi:** GPU: NVIDIA GeForce RTX 2050, 4096 MiB, 610.91 | Max CUDA Version: UNKNOWN
- **nvcc path:** /usr/local/cuda-13.4/bin/nvcc
- **nvcc version:** Cuda compilation tools, release 13.4, V13.4.92 Build cuda_13.4.r13.4/compiler.38855100_0
- **CUDA_HOME:** /usr/local/cuda-13.4
- **/usr/lib/wsl/lib in LD_LIBRARY_PATH:** No

## 4. Lean 4

- **elan:** MISSING: elan
- **lake:** MISSING: lake
- **lean:** MISSING: lean

## 5. Python

- **Interpreter:** /usr/bin/python3
- **Version:** Python 3.12.3

### Key Packages
- `numpy`: MISSING: numpy
- `pandas`: MISSING: pandas
- `polars`: MISSING: polars
- `pyarrow`: MISSING: pyarrow
- `scipy`: MISSING: scipy
- `scikit-learn`: MISSING: scikit-learn
- `matplotlib`: MISSING: matplotlib
- `jupyterlab`: MISSING: jupyterlab
- `networkx`: MISSING: networkx
- `kaggle`: MISSING: kaggle

## 6. Node.js

- **node:** MISSING: node
- **npm:** 11.13.0

## 7. Verification Items (V1–V8)

| ID | Claim | Status | Evidence / Notes |
|---|---|---|---|
| V1 | CUDA Toolkit 13.4 apt package exists for WSL-Ubuntu | PASS | Available: cuda-toolkit-13-0,cuda-toolkit-13-0-config-common cuda-toolkit-13,cuda-toolkit-13-config-common cuda-toolkit-13-1,cuda-toolkit-13-1-config-common cuda-toolkit-13-2,cuda-toolkit-13-2-config-common cuda-toolkit-13-3,cuda-toolkit-13-3-config-common cuda-toolkit-13-4,cuda-toolkit-13-4-config-common cuda-toolkit-13-5,cuda-toolkit-13-5-config-common |
| V2 | Driver supports installed CUDA toolkit | PENDING | nvidia-smi or nvcc missing |
| V3 | `cudarc` 0.19.10 exists with CUDA 13.x feature flag | CHECK | cudarc = "0.19.10"    # Safe and minimal CUDA bindings (verify CUDA 13.x feature flags in P-S.2) |
| V4 | IBM file names and columns (`HI-Small_Trans.csv`, etc.) | PENDING (manual) | Verify after S10 download |
| V5 | Reference stats (rows, laundering, accounts, banks, dates) | PENDING (manual) | Computed by profiler in Phase 3/4 |
| V6 | Dataset license terms | PENDING (manual) | Record in `docs/DATASET_LICENSE.md` |
| V7 | Rust >= 1.85 (edition 2024) | PASS | rustc 1.100.0 (0ef1bc386 2026-11-09) |
| V8 | Crate versions are current and maintained | PENDING (manual) | Verify per phase as crates are added |
