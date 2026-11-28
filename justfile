# STYX PROTOCOL — Workspace Task Runner

manifest := "rust/Cargo.toml"

# Check formatting across the workspace (used by CI)
fmt:
    cargo fmt --manifest-path {{manifest}} --all -- --check

# Automatically format all files in the workspace
fmt-fix:
    cargo fmt --manifest-path {{manifest}} --all


# Run Clippy with all warnings denied
lint:
    cargo clippy --manifest-path {{manifest}} --workspace --all-targets -- -D warnings

# Run tests via cargo-nextest (passes cleanly when 0 tests exist)
test:
    cargo nextest run --manifest-path {{manifest}} --workspace --no-tests=pass

# Check dependency licenses, advisories, and sources
deny:
    cargo deny --manifest-path {{manifest}} check

# Build workspace documentation with warnings denied
doc:
    RUSTDOCFLAGS="-D warnings" cargo doc --manifest-path {{manifest}} --workspace --no-deps

# Full local CI gate
ci: fmt lint test deny doc
