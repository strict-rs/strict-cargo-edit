# Expose `cargo upgrade` through a separate `cargo-edit-embed` crate

Add `crates/cargo-edit-embed` as a library-only workspace member. Embedding applications depend on `cargo-edit-embed`, which depends on `cargo-edit`. The existing `cargo-edit` package continues to ship `cargo-upgrade` and its other binaries under their current names, features, and install commands.

## Crate boundary and upstream maintenance

- **`cargo-edit` owns the upgrade algorithm.** Extract the existing binary-private command into one callable driver behind an `upgrade-driver` feature. The existing `upgrade` feature enables it. Both entry points use the same Clap grammar, workspace discovery, dependency selection, manifest edits, and targeted Cargo updates.
- **`cargo-edit-embed` owns the public embedding API.** It depends on the checkout's `cargo-edit` package with `default-features = false` and `features = ["upgrade-driver"]`. Put the public request builders, caller I/O, report aggregation, combined and separate write views, documentation, and consumer tests in this crate.
- Keep the existing upgrade code recognizable during extraction. Make the driver callable, pass invocation context and output explicitly, and expose native decisions, writes, and failures where they occur. Reconcile upstream algorithm changes in the shared driver so both entry points receive them.

## Public API

```rust
use cargo_edit_embed::upgrade::{self, UpgradeRequest};

let request = UpgradeRequest::in_dir(repository_root)
    .manifest_path("Cargo.toml")
    .recursive(true)
    .incompatible(true)
    .pinned(true)
    .exclude(declaration_keys);

let report = upgrade::run(&request)?;
```

- Support typed settings and the `OsString` arguments following `cargo upgrade`. Feed explicitly supplied settings and the manifest path through the command's existing fallible parser once. It owns defaults, repeated exclusions, conflicts, and validation. A newly merged upstream flag is usable through the argument API. Help and version return successful informational reports before workspace discovery.
- `run(&request)` is silent and returns `Result<UpgradeReport, UpgradeError>`. `run_with_observer` delivers live typed events. `run_with_io` accepts caller-owned stdout and stderr writers, per-stream terminal capabilities for automatic color, and an optional observer. Reuse the CLI renderer for tables, warnings, and Cargo output. The binary owns global logger initialization and process exit.
- `report.writes().all()` returns each confirmed path once, tagged by kind. `manifests()` and `lockfile()` expose separate views of the same evidence. `UpgradeError::report()` makes all three available after failure.

## Execution and error handling

- Resolve relative manifest paths, Cargo configuration, registry caches, and child commands from the explicit invocation directory. Repeated calls preserve the host working directory and logger. Call the linked upgrade driver directly and use native Cargo for workspace discovery, resolution, and lockfile updates.
- Record successful manifest writes immediately. Locate the effective lockfile before the first write-capable metadata call, honoring `resolver.lockfile-path`, `CARGO_RESOLVER_LOCKFILE_PATH`, and Cargo's relative-path rules. Observe creation or changed contents across Cargo commands, including failed exits. Preserve observation errors alongside the operation result. **Only an actual manifest edit triggers post-edit resolution and targeted updates.**
- Preserve declaration-key exclusions, native package identity for registry and lockfile work, workspace-only discovery for repairable manifests, and full all-features resolution after edits. Return matchable errors for input, selection, registry access, manifest operations, locked mode, resolution, child execution, and output failures. Retain initial and subsequent Cargo causes, targeted package IDs, exit status, captured streams, and completed writes. Embedding applications own exclusion inventories and any independent follow-up updates.

## Acceptance

1. Compare the existing CLI and the new crate on independent copies of the same fixtures. Check the resulting manifests and resolved graph for alias-only and canonical-only exclusions, including the exact `rkyv07` pin, feature, and member inheritance. Exercise typed input and raw CLI arguments.
2. Verify combined and separate write views for multiple manifests, lockfile-only creation, a configured or environment-overridden lockfile, a no-op, and dry run. Force post-edit resolution, nested Git update, and caller-writer failures. Match the native causes and compare reported paths with disk.
3. Run a consumer that depends only on `cargo-edit-embed` against two invocation directories in one process, with `cargo-upgrade` unavailable. Install the host logger between calls, check the working directory during callbacks, and exercise distinct registry and offline configurations. Verify silent mode, captured CLI output, and help, version, and invalid arguments outside a workspace.
4. Run `cargo fmt --all`, the new crate's tests and doctests with default features disabled, the existing `cargo-upgrade` CLI suite, `cargo hack test --each-feature --workspace`, and the repository's pinned Clippy gate. Build `cargo-upgrade` from `cargo-edit` with its existing `upgrade` feature to verify the package boundary.

Cross-reference these acceptance items with the implemented entry points, named tests, and actual gate outcomes at handoff.
