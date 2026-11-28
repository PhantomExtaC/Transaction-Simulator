#!/usr/bin/env bash
# STYX PROTOCOL — Reproducible Environment Report (P-S.1)
# Never fails hard on missing tools; emits "MISSING: <tool>" instead.

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
OUTPUT_PATH="${1:-${REPO_ROOT}/docs/ENVIRONMENT.md}"

mkdir -p "$(dirname "${OUTPUT_PATH}")"

TIMESTAMP_UTC="$(date -u +"%Y-%m-%dT%H:%M:%SZ")"

# Helper: run a command if present, else print "MISSING: <tool>"
probe_cmd() {
    local tool="$1"
    shift
    if command -v "${tool}" >/dev/null 2>&1; then
        local out
        if out="$("$@" 2>&1)"; then
            printf '%s' "${out}"
        else
            printf 'ERROR running %s: %s' "${tool}" "${out}"
        fi
    else
        printf 'MISSING: %s' "${tool}"
    fi
}

# --- System & WSL2 ---
OS_PRETTY="UNKNOWN"
if [[ -r /etc/os-release ]]; then
    OS_PRETTY="$(awk -F= '/^PRETTY_NAME=/{gsub(/"/,"",$2); print $2}' /etc/os-release)"
fi
KERNEL_INFO="$(uname -srmo 2>/dev/null || echo "UNKNOWN")"
WSL_HINT="No"
if grep -qiE "microsoft|wsl" /proc/version 2>/dev/null; then
    WSL_HINT="Yes ($(cat /proc/version | awk '{print $3}'))"
fi
CPU_CORES="$(nproc 2>/dev/null || echo "UNKNOWN")"
RAM_SUMMARY="$(free -h 2>/dev/null | awk '/^Mem:/{printf "Total: %s | Used: %s | Available: %s", $2, $3, $7}' || echo "UNKNOWN")"
SWAP_SUMMARY="$(free -h 2>/dev/null | awk '/^Swap:/{printf "Total: %s | Used: %s | Free: %s", $2, $3, $4}' || echo "UNKNOWN")"
DISK_SUMMARY="$(df -h "${REPO_ROOT}" 2>/dev/null | awk 'NR==2{printf "Filesystem: %s | Size: %s | Avail: %s | Use%%: %s", $1, $2, $4, $5}' || echo "UNKNOWN")"

# --- Rust Toolchain ---
RUSTC_VER="$(probe_cmd rustc rustc --version)"
CARGO_VER="$(probe_cmd cargo cargo --version)"
RUSTUP_ACTIVE="$(probe_cmd rustup rustup show active-toolchain)"
JUST_VER="$(probe_cmd just just --version)"
DENY_VER="$(probe_cmd cargo-deny cargo-deny --version)"
NEXTEST_VER="$(probe_cmd cargo-nextest cargo-nextest --version)"
LLVM_COV_VER="$(probe_cmd cargo-llvm-cov cargo-llvm-cov --version)"

# --- CUDA & GPU ---
NVIDIA_SMI_SUMMARY="MISSING: nvidia-smi"
DRIVER_VER=""
MAX_CUDA_VER=""
if command -v nvidia-smi >/dev/null 2>&1; then
    GPU_LINE="$(nvidia-smi --query-gpu=name,memory.total,driver_version --format=csv,noheader 2>/dev/null | head -n 1 || true)"
    MAX_CUDA_VER="$(nvidia-smi 2>/dev/null | sed -n 's/.*CUDA Version: \([0-9.]*\).*/\1/p' | head -n 1 || true)"
    DRIVER_VER="$(nvidia-smi --query-gpu=driver_version --format=csv,noheader 2>/dev/null | head -n 1 || true)"
    if [[ -n "${GPU_LINE}" ]]; then
        NVIDIA_SMI_SUMMARY="GPU: ${GPU_LINE} | Max CUDA Version: ${MAX_CUDA_VER:-UNKNOWN}"
    else
        NVIDIA_SMI_SUMMARY="ERROR: nvidia-smi returned no GPU info"
    fi
fi

NVCC_PATH="$(command -v nvcc 2>/dev/null || echo "MISSING: nvcc")"
NVCC_VER="MISSING: nvcc"
NVCC_RELEASE=""
if command -v nvcc >/dev/null 2>&1; then
    NVCC_VER="$(nvcc --version 2>&1 | grep -E "release|Build" | tr '\n' ' ' | sed 's/  */ /g; s/ $//')"
    NVCC_RELEASE="$(nvcc --version 2>&1 | sed -n 's/.*release \([0-9.]*\).*/\1/p' | head -n 1 || true)"
fi
CUDA_HOME_VAL="${CUDA_HOME:-UNSET}"
WSL_LIB_IN_LD="No"
if [[ ":${LD_LIBRARY_PATH:-}:" == *":/usr/lib/wsl/lib:"* ]]; then
    WSL_LIB_IN_LD="Yes"
fi

# --- Lean 4 ---
ELAN_VER="$(probe_cmd elan elan --version)"
LAKE_VER="$(probe_cmd lake lake --version)"
LEAN_VER="$(probe_cmd lean lean --version)"

# --- Python ---
PYTHON_BIN=""
if [[ -x "${REPO_ROOT}/python/.venv/bin/python" ]]; then
    PYTHON_BIN="${REPO_ROOT}/python/.venv/bin/python"
elif command -v python3 >/dev/null 2>&1; then
    PYTHON_BIN="$(command -v python3)"
fi

if [[ -n "${PYTHON_BIN}" ]]; then
    PYTHON_VER="$("${PYTHON_BIN}" --version 2>&1)"
    PYTHON_PKGS="$("${PYTHON_BIN}" - <<'PY'
import importlib.metadata as md
pkgs = ["numpy", "pandas", "polars", "pyarrow", "scipy", "scikit-learn", "matplotlib", "jupyterlab", "networkx", "kaggle"]
for p in pkgs:
    try:
        print(f"- `{p}`: {md.version(p)}")
    except md.PackageNotFoundError:
        print(f"- `{p}`: MISSING: {p}")
PY
)"
else
    PYTHON_VER="MISSING: python3"
    PYTHON_PKGS="- MISSING: python3"
fi

# --- Node.js ---
NODE_VER="$(probe_cmd node node --version)"
NPM_VER="$(probe_cmd npm npm --version)"

# --- Verification Items V1, V2, V3, V7 ---
# V1: CUDA Toolkit 13.4 apt package availability
V1_STATUS="PENDING"
V1_EVIDENCE="apt-cache not available"
if command -v apt-cache >/dev/null 2>&1; then
    V1_MATCHES="$(apt-cache search '^cuda-toolkit-13' 2>/dev/null | awk '{print $1}' | paste -sd ', ' - || true)"
    if [[ -n "${V1_MATCHES}" ]]; then
        if [[ "${V1_MATCHES}" == *"cuda-toolkit-13-4"* ]]; then
            V1_STATUS="PASS"
        else
            V1_STATUS="CHECK"
        fi
        V1_EVIDENCE="Available: ${V1_MATCHES}"
    else
        V1_STATUS="PENDING"
        V1_EVIDENCE="No cuda-toolkit-13-* packages found in apt cache (NVIDIA WSL repo not added yet?)"
    fi
fi

# V2: Driver supports installed toolkit
V2_STATUS="PENDING"
V2_EVIDENCE="nvidia-smi or nvcc missing"
if [[ -n "${MAX_CUDA_VER}" && -n "${NVCC_RELEASE}" ]]; then
    V2_EVIDENCE="Driver ${DRIVER_VER} supports CUDA <= ${MAX_CUDA_VER}; nvcc is ${NVCC_RELEASE} (confirm with P-S.2 cubin test)"
    # Compare major.minor numerically via awk
    if awk -v drv="${MAX_CUDA_VER}" -v tk="${NVCC_RELEASE}" 'BEGIN{exit !(tk <= drv)}'; then
        V2_STATUS="PASS (pending P-S.2)"
    else
        V2_STATUS="WARN (toolkit > driver)"
    fi
elif [[ -n "${MAX_CUDA_VER}" ]]; then
    V2_EVIDENCE="Driver ${DRIVER_VER} supports CUDA <= ${MAX_CUDA_VER}; nvcc MISSING"
fi

# V3: cudarc 0.19.10 availability
V3_STATUS="PENDING"
V3_EVIDENCE="cargo not available"
if command -v cargo >/dev/null 2>&1; then
    CUDARC_SEARCH="$(timeout 10 cargo search cudarc --limit 1 2>/dev/null | head -n 1 || true)"
    if [[ -n "${CUDARC_SEARCH}" ]]; then
        V3_STATUS="CHECK"
        V3_EVIDENCE="${CUDARC_SEARCH} (verify CUDA 13.x feature flags in P-S.2)"
    else
        V3_STATUS="PENDING"
        V3_EVIDENCE="cargo search failed or timed out (offline?)"
    fi
fi

# V7: Rust >= 1.85
V7_STATUS="PENDING"
V7_EVIDENCE="${RUSTC_VER}"
if [[ "${RUSTC_VER}" =~ rustc\ ([0-9]+)\.([0-9]+)\.([0-9]+) ]]; then
    R_MAJ="${BASH_REMATCH[1]}"
    R_MIN="${BASH_REMATCH[2]}"
    if (( R_MAJ > 1 || (R_MAJ == 1 && R_MIN >= 85) )); then
        V7_STATUS="PASS"
    else
        V7_STATUS="FAIL"
    fi
fi

# --- Write Report ---
cat > "${OUTPUT_PATH}" <<EOF
# STYX PROTOCOL — Environment Report

- **Generated (UTC):** ${TIMESTAMP_UTC}
- **Workspace:** \`${REPO_ROOT}\`

## 1. System & WSL2

- **OS:** ${OS_PRETTY}
- **Kernel:** ${KERNEL_INFO}
- **WSL2 detected:** ${WSL_HINT}
- **CPU cores:** ${CPU_CORES}
- **RAM:** ${RAM_SUMMARY}
- **Swap:** ${SWAP_SUMMARY}
- **Disk (workspace):** ${DISK_SUMMARY}

## 2. Rust Toolchain

- **rustc:** ${RUSTC_VER}
- **cargo:** ${CARGO_VER}
- **Active toolchain:** ${RUSTUP_ACTIVE}
- **just:** ${JUST_VER}
- **cargo-deny:** ${DENY_VER}
- **cargo-nextest:** ${NEXTEST_VER}
- **cargo-llvm-cov:** ${LLVM_COV_VER}

## 3. CUDA & GPU

- **nvidia-smi:** ${NVIDIA_SMI_SUMMARY}
- **nvcc path:** ${NVCC_PATH}
- **nvcc version:** ${NVCC_VER}
- **CUDA_HOME:** ${CUDA_HOME_VAL}
- **/usr/lib/wsl/lib in LD_LIBRARY_PATH:** ${WSL_LIB_IN_LD}

## 4. Lean 4

- **elan:** ${ELAN_VER}
- **lake:** ${LAKE_VER}
- **lean:** ${LEAN_VER}

## 5. Python

- **Interpreter:** ${PYTHON_BIN:-MISSING: python3}
- **Version:** ${PYTHON_VER}

### Key Packages
${PYTHON_PKGS}

## 6. Node.js

- **node:** ${NODE_VER}
- **npm:** ${NPM_VER}

## 7. Verification Items (V1–V8)

| ID | Claim | Status | Evidence / Notes |
|---|---|---|---|
| V1 | CUDA Toolkit 13.4 apt package exists for WSL-Ubuntu | ${V1_STATUS} | ${V1_EVIDENCE} |
| V2 | Driver supports installed CUDA toolkit | ${V2_STATUS} | ${V2_EVIDENCE} |
| V3 | \`cudarc\` 0.19.10 exists with CUDA 13.x feature flag | ${V3_STATUS} | ${V3_EVIDENCE} |
| V4 | IBM file names and columns (\`HI-Small_Trans.csv\`, etc.) | PENDING (manual) | Verify after S10 download |
| V5 | Reference stats (rows, laundering, accounts, banks, dates) | PENDING (manual) | Computed by profiler in Phase 3/4 |
| V6 | Dataset license terms | PENDING (manual) | Record in \`docs/DATASET_LICENSE.md\` |
| V7 | Rust >= 1.85 (edition 2024) | ${V7_STATUS} | ${V7_EVIDENCE} |
| V8 | Crate versions are current and maintained | PENDING (manual) | Verify per phase as crates are added |
EOF

echo "Environment report written to ${OUTPUT_PATH}"