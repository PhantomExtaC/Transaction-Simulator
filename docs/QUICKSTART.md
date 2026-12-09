# Styx Milestone-1 Quickstart

Reproduce the complete Milestone-1 pipeline—from raw CSV to a SHA-256 verified, invariant-checked synthetic dataset—in 4 commands from the repository root:

```bash
# Build the release CLI once
cargo build --manifest-path rust/Cargo.toml --release -p styx-cli
export PATH="$PWD/rust/target/release:$PATH"

# 1. Convert raw CSV into canonical typed Parquet
styx adapt convert \
  --config configs/adapters/ibm_aml_hi_small.toml \
  --input <PATH_TO_RAW_CSV> \
  --output output/quickstart/processed

# 2. Build the statistical profile bundle
styx profile run \
  --config configs/profile.toml \
  --adapter configs/adapters/ibm_aml_hi_small.toml \
  --input output/quickstart/processed \
  --output output/quickstart/profile

# 3. Generate synthetic transactions, edges, separate truth file, and manifest
styx generate --config configs/generate_quickstart.toml

# 4. Verify all SHA-256 manifest hashes and validate all INV-T*/INV-A*/INV-S*/INV-E* invariants
styx check output/quickstart/export --verify