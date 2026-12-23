# `cargo-edit-embed`

Use Rust `1.100` or newer. The `cargo-upgrade` release selects the matching `cargo-edit` driver with its `upgrade-driver` feature.

Run dependency upgrades from a Rust application. Start with `upgrade::UpgradeRequest::in_dir`, choose the manifest and upgrade options, and pass the request to `upgrade::run`.

Use `run_with_observer` for progress notifications or `run_with_io` to provide output streams. The returned report describes the manifests and lockfile that changed. On failure, inspect the partial report before deciding whether another upgrade is necessary.
