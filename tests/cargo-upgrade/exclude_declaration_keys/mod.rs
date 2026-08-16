use std::fs;
use std::path::Path;

use cargo_test_support::Project;
use cargo_test_support::prelude::*;

use crate::CargoCommand;
use crate::init_registry;
use cargo_test_support::current_dir;

const CANONICAL_KEY: &str = "my-package";
const SPECIAL_KEY: &str = "special-foo";
const LEGACY_KEY: &str = "legacy-foo";
const CANONICAL_VERSION: &str = "0.1.1";
const SPECIAL_VERSION: &str = "0.2.0";
const LEGACY_VERSION: &str = "20.0.0";
const UPGRADED_VERSION: &str = "99999.0.0";

#[cargo_test]
fn excluding_renamed_key_preserves_only_that_declaration() {
    let project = run_upgrade(&[SPECIAL_KEY]);

    assert_dependency_versions(
        &project,
        UPGRADED_VERSION,
        SPECIAL_VERSION,
        UPGRADED_VERSION,
    );
}

#[cargo_test]
fn excluding_canonical_key_does_not_exclude_aliases() {
    let project = run_upgrade(&[CANONICAL_KEY]);

    assert_dependency_versions(
        &project,
        CANONICAL_VERSION,
        UPGRADED_VERSION,
        UPGRADED_VERSION,
    );
}

#[cargo_test]
fn repeated_exclusions_select_declarations_independently() {
    let project = run_upgrade(&[CANONICAL_KEY, SPECIAL_KEY]);

    assert_dependency_versions(
        &project,
        CANONICAL_VERSION,
        SPECIAL_VERSION,
        UPGRADED_VERSION,
    );
}

#[cargo_test]
fn excluding_all_declaration_keys_leaves_all_unchanged() {
    let project = run_upgrade(&[CANONICAL_KEY, SPECIAL_KEY, LEGACY_KEY]);

    assert_dependency_versions(&project, CANONICAL_VERSION, SPECIAL_VERSION, LEGACY_VERSION);
}

#[cargo_test]
fn no_exclusions_preserve_ordinary_upgrade_eligibility() {
    let project = run_upgrade(&[]);

    assert_dependency_versions(
        &project,
        UPGRADED_VERSION,
        UPGRADED_VERSION,
        UPGRADED_VERSION,
    );
}

fn run_upgrade(excluded_declaration_keys: &[&str]) -> Project {
    init_registry();
    let project = Project::from_template(current_dir!().join("in"));
    let project_root = project.root();

    let command = snapbox::cmd::Command::cargo_ui().arg("upgrade").args([
        "--recursive",
        "--incompatible",
        "--pinned",
        "--verbose",
    ]);
    let command = excluded_declaration_keys
        .iter()
        .copied()
        .fold(command, |command, key| command.args(["--exclude", key]));
    command.current_dir(&project_root).assert().success();

    project
}

fn assert_dependency_versions(
    project: &Project,
    canonical_version: &str,
    special_version: &str,
    legacy_version: &str,
) {
    let project_root = project.root();
    let manifest = read_manifest(&project_root.join("Cargo.toml"));

    assert_workspace_dependency(&manifest, CANONICAL_KEY, None, canonical_version);
    assert_workspace_dependency(&manifest, SPECIAL_KEY, Some(CANONICAL_KEY), special_version);
    assert_workspace_dependency(&manifest, LEGACY_KEY, Some(CANONICAL_KEY), legacy_version);

    assert_inherited_dependency(&project_root, "canonical", CANONICAL_KEY);
    assert_inherited_dependency(&project_root, "special", SPECIAL_KEY);
    assert_inherited_dependency(&project_root, "legacy", LEGACY_KEY);
}

fn read_manifest(path: &Path) -> toml_edit::DocumentMut {
    fs::read_to_string(path).unwrap().parse().unwrap()
}

fn assert_workspace_dependency(
    manifest: &toml_edit::DocumentMut,
    declaration_key: &str,
    package_name: Option<&str>,
    version: &str,
) {
    let dependency = manifest["workspace"]["dependencies"][declaration_key]
        .as_inline_table()
        .unwrap();

    assert_eq!(
        dependency.get("package").and_then(|value| value.as_str()),
        package_name
    );
    assert_eq!(
        dependency.get("version").and_then(|value| value.as_str()),
        Some(version)
    );
    assert_eq!(
        dependency
            .get("default-features")
            .and_then(|value| value.as_bool()),
        Some(false)
    );
}

fn assert_inherited_dependency(project_root: &Path, member: &str, declaration_key: &str) {
    let manifest = read_manifest(&project_root.join(member).join("Cargo.toml"));

    assert_eq!(
        manifest["dependencies"][declaration_key]["workspace"].as_bool(),
        Some(true)
    );
}
