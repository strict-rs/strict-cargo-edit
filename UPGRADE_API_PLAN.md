# Expose `cargo upgrade` as a Rust library operation

Move the upgrade implementation into `cargo_edit::upgrade` and have the binary call it. The library owns dependency selection, manifest edits, Cargo resolution, and the resulting diagnostics. Callers choose their targets and exclusion keys and own any additional maintenance steps.

## Public API

Keep the package name `cargo-edit`. Expose the operation with `default-features = false`.

```rust
use cargo_edit::upgrade::{self, UpgradeRequest};

let request = UpgradeRequest::in_dir(repository_root)
    .manifest_path("Cargo.toml")
    .recursive(true)
    .incompatible(true)
    .pinned(true)
    .exclude(declaration_keys);

let result = upgrade::run(&request);
```

`run` returns `Result<UpgradeReport, UpgradeError>` and `UpgradeError::report()` exposes the partial report. Support the existing compatible-upgrade policy, package selectors, Rust-version policy, dry run, and locked mode. An omitted recursive setting follows the compatible-upgrade setting.

## Writes and diagnostics

- Return each confirmed path once from `report.writes().all()`, tagged as a manifest or lockfile. Provide separate `manifests()` and `lockfile()` views of the same evidence on success and failure.
- Record completed manifest writes immediately. Locate the workspace lockfile before initial write-capable metadata, honoring Cargo's configured lockfile path, environment override, and relative path rules. Observe creation and content changes across resolution and update commands, including failed exits. Preserve observation errors alongside the outcome.
- Return matchable failures for manifests, registry access, locked mode, missing selectors, resolution, and precise, Git, or recursive updates. Keep original Cargo resolution errors through workspace-only discovery and later failures. Preserve package IDs, launch errors, exit status, and captured streams for Cargo updates. Report declaration keys and underlying package names independently.

## Execution and CLI compatibility

- Use the explicit invocation directory for relative manifest paths, Cargo child processes, registry configuration, and cache lookup. The CLI supplies its actual invocation directory.
- Keep logger setup, color, verbosity, and terminal rendering in the binary. Provide `run_with_observer` for live typed events. The ordinary library operation can be called repeatedly and does not write to the terminal or change the caller's working directory.
- Preserve repair through workspace-only discovery and manifest-key exclusions. Trigger post-edit resolution and targeted updates only after actual manifest writes. Require full all-features resolution after edits and preserve completed writes on subsequent failure.

## Acceptance

1. Exercise the public API against the renamed-dependency fixture. Excluding `rkyv07` preserves its exact pin, feature, and inheritance while `rkyv` and `itoa` advance. Excluding `rkyv` protects only the canonical declaration. Verify the graph with Cargo.
2. Assert both write views for multiple manifests, lockfile-only creation, an alternate lockfile, and a no-op. Match typed causes for post-edit resolution and nested update failures and compare reported writes with disk.
3. Call the API twice in one host with different invocation directories and install the host's logger between calls. Check the working directory during callbacks and verify per-invocation registry and offline configuration.
4. Compile the library usage example and run `cargo test --no-default-features --test upgrade_api`, the CLI suite, the workspace each-feature matrix, and the repository's pinned Clippy gate.
