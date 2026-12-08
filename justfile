set shell := ["bash", "-euo", "pipefail", "-c"]
set windows-shell := ["bash", "-euo", "pipefail", "-c"]

# Lists the available commands.
default:
    @just --list

# Fetches locked Cargo dependencies.
setup:
    cargo fetch --locked

# Runs formatting, license, and unused-dependency checks without building.
check:
    just --fmt --check
    cargo fmt --all --check
    cargo deny --locked check licenses bans sources
    cargo shear

# Applies automatic formatting to the justfile and Rust sources.
fix:
    just --fmt --unstable
    cargo fmt --all

# Runs clippy with warnings denied and executes all workspace tests via nextest.
test:
    cargo clippy --workspace --locked --all-targets --all-features -- -D warnings
    cargo nextest run --workspace --locked --all-features

# Builds release artifacts across all workspace crates and features.
build:
    cargo build --workspace --locked --release --all-features

# Runs full verification: checks, tests, release build, docs.rs rustdoc, and package size checks.
verify: check test build
    DOCS_RS=1 RUSTDOCFLAGS="--cfg docsrs" cargo doc --workspace --locked --no-deps --all-features
    cargo package --locked --list -p oxiimg-avif-ffi
    cargo package --locked --list -p oxiimg
    rm -f target/package/oxiimg-avif-ffi-*.crate target/package/oxiimg-*.crate
    cargo package --locked --no-verify --exclude-lockfile -p oxiimg-avif-ffi
    cargo package --locked --no-verify --exclude-lockfile -p oxiimg
    for crate in target/package/oxiimg-avif-ffi-*.crate target/package/oxiimg-*.crate; do test -f "$crate" && test "$(wc -c < "$crate")" -lt 10485760 || exit 1; done
