use std::fs;
use std::path::Path;

use cargo_test_support::Project;
use cargo_test_support::prelude::*;

use crate::init_registry;
use crate::workspace_upgrade;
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
    let command = excluded_declaration_keys
        .iter()
        .copied()
        .fold(workspace_upgrade(&project), |command, key| {
            command.args(["--exclude", key])
        });
    command.assert().success();

    project
}

fn pinned_workspace() -> Project {
    use cargo_test_support::registry::{self, Package};
    registry::init();
    Package::new("rkyv", "0.7.46")
        .feature("archive_be", &[])
        .feature("alloc", &[])
        .publish();
    for version in ["0.8.0", "0.8.18"] {
        Package::new("rkyv", version)
            .feature("alloc", &[])
            .publish();
    }
    for version in ["1.0.14", "1.0.15"] {
        Package::new("itoa", version).publish();
    }
    Project::from_template(current_dir!().join("pinned"))
}

fn assert_pinned_workspace(project: &Project, canonical: &str, alias: &str, feature: &str) {
    let root = read_manifest(&project.root().join("Cargo.toml"));
    let dependencies = &root["workspace"]["dependencies"];
    assert_eq!(dependencies["rkyv"].as_str(), Some(canonical));
    assert_eq!(dependencies["rkyv07"]["package"].as_str(), Some("rkyv"));
    assert_eq!(dependencies["rkyv07"]["version"].as_str(), Some(alias));
    let features = dependencies["rkyv07"]["features"].as_array().unwrap();
    assert_eq!(
        features
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect::<Vec<_>>(),
        [feature]
    );
    assert_eq!(
        root["dependencies"]["rkyv"]["workspace"].as_bool(),
        Some(true)
    );
    assert_inherited_dependency(&project.root(), "legacy", "rkyv07");
    let member = read_manifest(&project.root().join("legacy/Cargo.toml"));
    assert_eq!(member["dependencies"]["itoa"].as_str(), Some("=1.0.15"));
}

#[cargo_test]
fn excluded_pinned_alias_preserves_its_feature_and_resolves_both_versions() {
    let project = pinned_workspace();
    workspace_upgrade(&project)
        .args(["--exclude", "rkyv07"])
        .assert()
        .success();
    assert_pinned_workspace(&project, "0.8.18", "=0.7.46", "archive_be");

    let metadata = crate::locked_metadata(&project);
    let versions: std::collections::BTreeSet<_> = metadata
        .packages
        .iter()
        .filter(|package| package.name.as_str() == "rkyv")
        .map(|package| package.version.to_string())
        .collect();
    assert_eq!(versions, ["0.7.46".to_owned(), "0.8.18".to_owned()].into());
}

#[cargo_test]
fn excluded_canonical_key_allows_a_compatible_alias_to_advance() {
    let project = pinned_workspace();
    let mut manifest = read_manifest(&project.root().join("Cargo.toml"));
    manifest["workspace"]["dependencies"]["rkyv07"]["features"]
        .as_array_mut()
        .unwrap()
        .replace(0, "alloc");
    project.change_file("Cargo.toml", &manifest.to_string());
    workspace_upgrade(&project)
        .args(["--exclude", "rkyv"])
        .assert()
        .success();
    assert_pinned_workspace(&project, "0.8.0", "=0.8.18", "alloc");
    crate::locked_metadata(&project);
}

#[cargo_test]
fn losing_a_requested_feature_reports_cargos_error_and_the_written_manifests() {
    let project = pinned_workspace();
    crate::all_features_metadata(&project).assert().success();
    let output = workspace_upgrade(&project)
        .args(["--exclude", "rkyv"])
        .assert()
        .failure();
    let stderr = std::str::from_utf8(&output.get_output().stderr).unwrap();
    for detail in [
        "upgrade failed after writing",
        "failed to resolve the edited workspace",
        "rkyv",
        "archive_be",
    ] {
        assert!(stderr.contains(detail), "{stderr}");
    }
    let writes = stderr
        .lines()
        .find(|line| line.contains("upgrade failed after writing"))
        .unwrap();
    let paths = writes
        .split_once("after writing ")
        .unwrap()
        .1
        .split(", ")
        .map(Path::new)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        paths,
        [Path::new("Cargo.toml"), Path::new("legacy/Cargo.toml")].into()
    );
    assert_pinned_workspace(&project, "0.8.0", "=0.8.18", "archive_be");
    crate::all_features_metadata(&project).assert().failure();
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
