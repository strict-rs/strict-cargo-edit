use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use cargo_test_support::current_dir;
use cargo_test_support::prelude::*;
use cargo_test_support::registry::{self, Package, RegistryBuilder, TestRegistry};
use cargo_test_support::{Project, ProjectBuilder, git, paths};
use toml_edit::{Array, DocumentMut, InlineTable};

use crate::{CargoCommand, all_features_metadata, locked_metadata, workspace_upgrade};

fn project() -> Project {
    Project::from_template(current_dir!().join("in"))
}

fn publish_dependencies() {
    for version in ["1.0.14", "1.0.15"] {
        Package::new("itoa", version).publish();
    }
    Package::new("gg-alloc", "1.0.0").publish();
}

fn private_registry_project(builder: RegistryBuilder) -> (TestRegistry, Project) {
    let registry = builder
        .alternative()
        .http_index()
        .credential_provider(&["cargo:token"])
        .auth_required()
        .build();
    Package::new("itoa", "1.0.14").alternative(true).publish();
    let project = project();
    project.change_file(
        "Cargo.toml",
        "[package]\nname='graph-user'\nversion='0.1.0'\nedition='2024'\n[lib]\npath='lib.rs'\n[dependencies]\nitoa={version='=1.0.14',registry='alternative'}\n",
    );
    (registry, project)
}

#[cargo_test]
fn authenticated_sparse_upgrades_refresh_a_locked_version_through_cargo() {
    let (_registry, project) = private_registry_project(RegistryBuilder::new());
    all_features_metadata(&project).assert().success();
    let original_lock = project.read_file("Cargo.lock");
    Package::new("itoa", "1.0.15").alternative(true).publish();
    workspace_upgrade(&project)
        .arg("--dry-run")
        .assert()
        .success();
    assert_eq!(original_lock, project.read_file("Cargo.lock"));
    workspace_upgrade(&project).assert().success();
    let metadata = locked_metadata(&project);
    assert!(metadata.packages.iter().any(|package| {
        package.name.as_str() == "itoa" && package.version.to_string() == "1.0.15"
    }));
}

#[cargo_test]
fn missing_private_registry_credentials_preserve_the_manifest() {
    let (_registry, project) =
        private_registry_project(RegistryBuilder::new().no_configure_token());
    let original = project.read_file("Cargo.toml");
    workspace_upgrade(&project).assert().failure();
    assert_eq!(original, project.read_file("Cargo.toml"));
    assert!(!project.root().join("Cargo.lock").exists());
}

fn with_git_feature(feature: &str) -> Project {
    let dep = git::new("git-dep", git_package);
    workspace_with_git(&dep, feature)
}

fn git_package(builder: ProjectBuilder) -> ProjectBuilder {
    builder
        .file("Cargo.toml", include_str!("git/Cargo.toml"))
        .file("src/lib.rs", "")
}

fn workspace_with_git(dep: &Project, feature: &str) -> Project {
    let project = project();
    let mut manifest: DocumentMut = project.read_file("Cargo.toml").parse().unwrap();
    let mut spec = InlineTable::new();
    spec.insert("git", dep.url().as_str().into());
    spec.insert("features", Array::from_iter([feature]).into());
    manifest["dependencies"]["git-dep"] = toml_edit::value(spec);
    project.change_file("Cargo.toml", &manifest.to_string());
    project
}

#[cargo_test]
fn git_update_fetches_a_revision_absent_from_the_callers_cache() {
    registry::init();
    publish_dependencies();
    let (dep, repo) = git::new_repo("git-dep", git_package);
    let project = workspace_with_git(&dep, "available");
    all_features_metadata(&project).assert().success();
    dep.change_file("src/lib.rs", "pub const REVISION: u8 = 2;");
    git::add(&repo);
    let new_revision = git::commit(&repo).to_string();

    snapbox::cmd::Command::cargo_ui()
        .args(["upgrade", "--pinned", "--recursive=false"])
        .current_dir(project.root())
        .assert()
        .success();
    let metadata = locked_metadata(&project);
    let dep = metadata
        .packages
        .iter()
        .find(|p| p.name.as_str() == "git-dep")
        .unwrap();
    let source = url::Url::parse(&dep.source.as_ref().unwrap().repr).unwrap();
    assert_eq!(source.fragment(), Some(new_revision.as_str()));
}

#[cargo_test]
fn resolves_git_and_optional_dependencies_from_an_empty_cache() {
    let _registry = RegistryBuilder::new().http_index().build();
    publish_dependencies();
    let project = with_git_feature("available");
    assert!(!paths::cargo_home().join("registry").exists());
    assert!(!paths::cargo_home().join("git").exists());
    workspace_upgrade(&project).assert().success();
    let metadata = locked_metadata(&project);
    for name in ["gg-alloc", "git-dep", "itoa"] {
        assert!(metadata.packages.iter().any(|p| p.name.as_str() == name));
    }
    assert_eq!(itoa_requirement(&project), "=1.0.15");
}

#[cargo_test]
fn invalid_git_feature_survives_discovery_and_an_unrelated_edit() {
    let _registry = RegistryBuilder::new().http_index().build();
    publish_dependencies();
    let project = with_git_feature("nonexistent");
    assert!(!paths::cargo_home().join("registry").exists());
    let output = workspace_upgrade(&project).assert().failure();
    let stderr = std::str::from_utf8(&output.get_output().stderr).unwrap();
    for detail in [
        "failed to resolve the edited workspace",
        "git-dep",
        "nonexistent",
        "upgrade failed after writing Cargo.toml",
    ] {
        assert!(stderr.contains(detail), "{stderr}");
    }
    assert_eq!(itoa_requirement(&project), "=1.0.15");
}

#[cargo_test]
fn unmodified_broken_workspace_returns_the_initial_resolution_error() {
    registry::init();
    publish_dependencies();
    let project = with_git_feature("nonexistent");
    let before = project.read_file("Cargo.toml");
    let result = workspace_upgrade(&project)
        .args(["--exclude", "itoa", "--exclude", "gg-alloc"])
        .assert()
        .failure();
    let stderr = std::str::from_utf8(&result.get_output().stderr).unwrap();
    assert!(
        stderr.contains("git-dep") && stderr.contains("nonexistent"),
        "{stderr}"
    );
    assert_eq!(project.read_file("Cargo.toml"), before);
}

#[cargo_test]
fn discovery_can_repair_an_initially_unresolvable_requirement() {
    registry::init();
    Package::new("itoa", "1.0.15").publish();
    Package::new("gg-alloc", "1.0.0").publish();
    let project = project();
    all_features_metadata(&project).assert().failure();
    workspace_upgrade(&project).assert().success();
    assert_eq!(itoa_requirement(&project), "=1.0.15");
    locked_metadata(&project);
}

#[cargo_test]
fn dry_run_preserves_the_manifest_and_missing_lockfile() {
    registry::init();
    publish_dependencies();
    let project = project();
    let original = project.read_file("Cargo.toml");
    workspace_upgrade(&project)
        .arg("--dry-run")
        .assert()
        .success();
    assert_eq!(project.read_file("Cargo.toml"), original);
    assert!(!project.root().join("Cargo.lock").exists());
}

#[cargo_test]
fn precise_update_can_fetch_a_dependency_needed_only_by_the_requested_version() {
    let _registry = RegistryBuilder::new().http_index().build();
    Package::new("gg-alloc", "1.0.0").publish();
    Package::new("older-only", "1.0.0").publish();
    Package::new("itoa", "1.0.14").publish();
    Package::new("itoa", "1.0.15")
        .dep("older-only", "1")
        .publish();
    Package::new("itoa", "1.0.16").publish();
    let project = project();
    workspace_upgrade(&project)
        .args(["-p", "itoa@1.0.15"])
        .assert()
        .success();
    let metadata = locked_metadata(&project);
    assert!(
        metadata
            .packages
            .iter()
            .any(|p| p.name.as_str() == "itoa" && p.version.to_string() == "1.0.15")
    );
    assert!(
        metadata
            .packages
            .iter()
            .any(|p| p.name.as_str() == "older-only")
    );
}

#[cargo_test]
fn recursive_update_fetches_a_new_transitive_release() {
    let _registry = RegistryBuilder::new().http_index().build();
    Package::new("gg-alloc", "1.0.0").publish();
    Package::new("leaf", "1.0.0").publish();
    Package::new("itoa", "1.0.14").dep("leaf", "1").publish();
    let project = project();
    all_features_metadata(&project).assert().success();

    Package::new("leaf", "1.0.1").publish();
    Package::new("itoa", "1.0.15").dep("leaf", "1").publish();
    workspace_upgrade(&project).assert().success();
    let metadata = locked_metadata(&project);
    assert!(
        metadata
            .packages
            .iter()
            .any(|p| p.name.as_str() == "leaf" && p.version.to_string() == "1.0.1")
    );
}

#[cargo_test]
fn unused_git_declaration_never_triggers_a_workspace_wide_update() {
    registry::init();
    Package::new("gg-alloc", "1.0.0").dep("leaf", "1").publish();
    Package::new("leaf", "1.0.0").publish();
    Package::new("itoa", "1.0.14").publish();
    let project = with_git_feature("available");
    let mut manifest: DocumentMut = project.read_file("Cargo.toml").parse().unwrap();
    let unused = manifest["dependencies"]
        .as_table_mut()
        .unwrap()
        .remove("git-dep")
        .unwrap();
    manifest["workspace"]["dependencies"]["git-dep"] = unused;
    project.change_file("Cargo.toml", &manifest.to_string());
    all_features_metadata(&project).assert().success();
    Package::new("leaf", "1.0.1").publish();
    Package::new("itoa", "1.0.15").publish();
    snapbox::cmd::Command::cargo_ui()
        .args(["upgrade", "--pinned", "--recursive=false"])
        .current_dir(project.root())
        .assert()
        .success();
    let metadata = locked_metadata(&project);
    assert_eq!(itoa_requirement(&project), "=1.0.15");
    assert!(
        metadata
            .packages
            .iter()
            .any(|p| p.name.as_str() == "leaf" && p.version.to_string() == "1.0.0")
    );
}

fn itoa_requirement(project: &Project) -> String {
    let manifest: DocumentMut = project.read_file("Cargo.toml").parse().unwrap();
    manifest["dependencies"]["itoa"]
        .as_str()
        .unwrap()
        .to_owned()
}

// Observe the sparse index, its configuration, and every archive served by this registry.
fn counted_registry() -> (TestRegistry, Arc<AtomicUsize>) {
    let requests = Arc::new(AtomicUsize::new(0));
    let mut builder = RegistryBuilder::new().http_index();
    for path in [
        "/index/config.json",
        "/index/it/oa/itoa",
        "/index/gg/-a/gg-alloc",
        "/dl/itoa/1.0.14/download",
        "/dl/itoa/1.0.15/download",
        "/dl/gg-alloc/1.0.0/download",
    ] {
        let requests = Arc::clone(&requests);
        builder = builder.add_responder(path, move |req, server| {
            requests.fetch_add(1, Ordering::SeqCst);
            if path.starts_with("/index/") {
                server.index(req)
            } else {
                server.dl(req)
            }
        });
    }
    let unknown = Arc::clone(&requests);
    let registry = builder
        .not_found_handler(move |_, _| {
            unknown.fetch_add(1, Ordering::SeqCst);
            registry::Response {
                code: 404,
                headers: vec![],
                body: vec![],
            }
        })
        .build();
    publish_dependencies();
    (registry, requests)
}

fn offline_upgrade(warm: bool, via_env: bool) {
    let (_registry, requests) = counted_registry();
    let project = project();
    if warm {
        let original = project.read_file("Cargo.toml");
        workspace_upgrade(&project).assert().success();
        assert!(requests.swap(0, Ordering::SeqCst) > 0);
        project.change_file("Cargo.toml", &original);
    }
    let command = if via_env {
        workspace_upgrade(&project).env("CARGO_NET_OFFLINE", "true")
    } else {
        project.change_file(".cargo/config.toml", "include = ['policy.toml']");
        project.change_file(".cargo/policy.toml", "[net]\noffline = true");
        workspace_upgrade(&project)
    };
    if warm {
        command.assert().success();
        assert_eq!(itoa_requirement(&project), "=1.0.15");
        assert_eq!(requests.load(Ordering::SeqCst), 0);
        all_features_metadata(&project)
            .args(["--offline", "--locked"])
            .assert()
            .success();
    } else {
        let result = command.assert().failure();
        let stderr = std::str::from_utf8(&result.get_output().stderr).unwrap();
        assert!(
            stderr.contains("offline") && stderr.contains("itoa"),
            "{stderr}"
        );
        assert_eq!(itoa_requirement(&project), "=1.0.14");
    }
    assert_eq!(requests.load(Ordering::SeqCst), 0);
}

#[cargo_test]
fn offline_environment_with_warm_cache() {
    offline_upgrade(true, true);
}

#[cargo_test]
fn offline_environment_with_cold_cache() {
    offline_upgrade(false, true);
}

#[cargo_test]
fn offline_config_with_warm_cache() {
    offline_upgrade(true, false);
}

#[cargo_test]
fn offline_config_with_cold_cache() {
    offline_upgrade(false, false);
}

#[cargo_test]
fn external_manifest_uses_the_callers_registry_and_offline_policy() {
    let (_registry, requests) = counted_registry();
    let _empty = RegistryBuilder::new()
        .alternative_named("empty-registry")
        .http_index()
        .build();
    let project = project();
    project.change_file(
        ".cargo/config.toml",
        "[source.crates-io]\nreplace-with = 'empty-registry'",
    );
    let caller = paths::root().join("caller");
    std::fs::create_dir_all(caller.join(".cargo")).unwrap();
    std::fs::write(caller.join(".cargo/config.toml"), "[net]\noffline = true").unwrap();
    let original = project.read_file("Cargo.toml");
    let upgrade = || {
        workspace_upgrade(&project)
            .arg("--manifest-path")
            .arg(project.root().join("Cargo.toml"))
            .current_dir(&caller)
    };
    upgrade()
        .env("CARGO_NET_OFFLINE", "false")
        .assert()
        .success();
    assert_eq!(itoa_requirement(&project), "=1.0.15");
    assert!(requests.swap(0, Ordering::SeqCst) > 0);
    project.change_file("Cargo.toml", &original);
    upgrade().assert().success();
    assert_eq!(itoa_requirement(&project), "=1.0.15");
    assert_eq!(requests.load(Ordering::SeqCst), 0);
}
