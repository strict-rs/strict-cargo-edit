use std::path::Path;

use cargo_test_support::file;
use cargo_test_support::prelude::*;
use cargo_test_support::{Project, project};
use snapbox::Data;

use crate::CargoCommand;

// Materialize this only in the test project. Cargo scans checked-in Cargo.toml
// files when consumers load this repository as a Git dependency.
pub(super) const MALFORMED_MANIFEST: &str = "This is clearly not a valid Cargo.toml.\n";

pub(super) fn assert_rejects_malformed_manifest(
    project: &Project,
    cwd: &Path,
    manifest_path: Option<&Path>,
    stderr: Data,
) {
    let mut command = snapbox::cmd::Command::cargo_ui().arg("upgrade");
    if let Some(manifest_path) = manifest_path {
        command = command.arg("--manifest-path").arg(manifest_path);
    }
    command
        .current_dir(cwd)
        .assert()
        .code(1)
        .stdout_eq(file!["stdout.term.svg"])
        .stderr_eq(stderr);

    assert_eq!(project.read_file("Cargo.toml"), MALFORMED_MANIFEST);
    assert!(!project.root().join("Cargo.lock").exists());
}

pub(super) fn assert_rejects_explicit_manifest(target: &Project, manifest_path: &str) {
    let caller = project().at("caller").file("src/lib.rs", "").build();
    assert_rejects_malformed_manifest(
        target,
        &caller.root(),
        Some(&target.root().join(manifest_path)),
        file!["explicit.stderr.term.svg"],
    );
    assert!(!caller.root().join("Cargo.lock").exists());
}

fn standalone_project() -> Project {
    project()
        .file("Cargo.toml", MALFORMED_MANIFEST)
        .file("src/lib.rs", "")
        .build()
}

#[cargo_test]
fn discovered_from_current_directory() {
    let project = standalone_project();
    assert_rejects_malformed_manifest(&project, &project.root(), None, file!["stderr.term.svg"]);
    assert_eq!(project.read_file("src/lib.rs"), "");
}

#[cargo_test]
fn selected_by_manifest_path() {
    let project = standalone_project();
    assert_rejects_explicit_manifest(&project, "Cargo.toml");
    assert_eq!(project.read_file("src/lib.rs"), "");
}
