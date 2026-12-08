use cargo_test_support::file;
use cargo_test_support::prelude::*;
use cargo_test_support::{Project, project};

use crate::invalid_manifest::{
    MALFORMED_MANIFEST, assert_rejects_explicit_manifest, assert_rejects_malformed_manifest,
};

const MEMBER_MANIFEST: &str = "\
[package]
name = \"member\"
version = \"0.1.0\"
edition = \"2024\"
workspace = \"..\"
";

fn workspace_project() -> Project {
    project()
        .file("Cargo.toml", MALFORMED_MANIFEST)
        .file("member/Cargo.toml", MEMBER_MANIFEST)
        .file("member/src/lib.rs", "")
        .build()
}

fn assert_member_preserved(project: &Project) {
    assert_eq!(project.read_file("member/Cargo.toml"), MEMBER_MANIFEST);
    assert_eq!(project.read_file("member/src/lib.rs"), "");
    assert!(!project.root().join("member/Cargo.lock").exists());
}

#[cargo_test]
fn discovered_from_member_directory() {
    let project = workspace_project();
    assert_rejects_malformed_manifest(
        &project,
        &project.root().join("member"),
        None,
        file!["stderr.term.svg"],
    );
    assert_member_preserved(&project);
}

#[cargo_test]
fn selected_by_member_manifest_path() {
    let project = workspace_project();
    assert_rejects_explicit_manifest(&project, "member/Cargo.toml");
    assert_member_preserved(&project);
}
