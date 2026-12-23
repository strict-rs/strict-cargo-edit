use std::cell::Cell;
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use cargo_edit_embed::upgrade::{
    self, ArgumentErrorKind, DecisionReason, ExecutionFailure, InformationalOutput, LockfileChange,
    MetadataError, MetadataStage, UpdateKind, UpgradeEvent, UpgradeFailure, UpgradeIo,
    UpgradeReport, UpgradeRequest, WrittenPath, WrittenPathKind,
};
use cargo_test_support::prelude::*;
use cargo_test_support::registry::{self, Package, RegistryBuilder};
use cargo_test_support::{Project, git, paths, project};
use toml_edit::{Array, DocumentMut, InlineTable, value};

// Cargo omits nested packages from the archive. Materialize each host's workspace
// from package-local inputs so the same tests can run against the published driver.
fn fixture_at(directory: &str) -> Project {
    project()
        .at(directory)
        .file("Cargo.toml", include_str!("fixtures/workspace.toml"))
        .file("lib.rs", "")
        .file("legacy/Cargo.toml", include_str!("fixtures/legacy.toml"))
        .file("legacy/lib.rs", "")
        .build()
}

fn publish_packages() {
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
}

fn host(case: &str, project: &Project) -> snapbox::cmd::Command {
    snapbox::cmd::Command::new(std::env::current_exe().unwrap())
        .test_env()
        .current_dir(paths::root())
        .args(["--ignored", "--exact", "embedded_host", "--nocapture"])
        .env("UPGRADE_EMBED_CASE", case)
        .env("UPGRADE_EMBED_TARGET", project.root())
}

#[cargo_test]
fn typed_and_raw_requests_match_the_cli_fixtures_in_one_host() {
    registry::init();
    publish_packages();
    let first = fixture_at("case");
    let second = fixture_at("second").root();
    let mut manifest = read_manifest(&second.join("Cargo.toml"));
    manifest["workspace"]["dependencies"]["rkyv07"]["features"] =
        value(Array::from_iter(["alloc"]));
    fs::write(second.join("Cargo.toml"), manifest.to_string()).unwrap();

    // Cargo and rustc are complete paths. The host and its children cannot resolve cargo-upgrade
    // from PATH.
    let cargo = Path::new(env!("CARGO"));
    let rustc = cargo.with_file_name(format!("rustc{}", std::env::consts::EXE_SUFFIX));
    let pass = host("requests", &first)
        .args(["--format", "terse"])
        .env("UPGRADE_EMBED_SECOND", second)
        .env("PATH", paths::root())
        .env("CARGO", cargo)
        .env("RUSTC", rustc)
        .assert()
        .success();
    assert!(pass.get_output().stderr.is_empty());
    let stdout = std::str::from_utf8(&pass.get_output().stdout).unwrap();
    let harness_lines: Vec<_> = stdout
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with("test result:"))
        .collect();
    assert_eq!(harness_lines, ["running 1 test", "."]);
}

#[cargo_test]
fn reports_a_configured_lockfile_and_obeys_the_env_override() {
    registry::init();
    publish_packages();
    let project = fixture_at("case");
    project.change_file(
        ".cargo/config.toml",
        "[resolver]\nlockfile-path = 'configured/Cargo.lock'\n",
    );
    host("lockfile", &project).assert().success();
    host("lockfile-env", &project)
        .env("CARGO_RESOLVER_LOCKFILE_PATH", "from-env/Cargo.lock")
        .assert()
        .success();
}

#[cargo_test]
fn exposes_retained_writes_after_a_native_resolution_error() {
    registry::init();
    publish_packages();
    host("resolution", &fixture_at("case")).assert().success();
}

#[cargo_test]
fn exposes_the_failed_update_with_its_native_output() {
    registry::init();
    publish_packages();
    let (dependency, repo) = git::new_repo("embed-git", |builder| {
        builder
            .file("Cargo.toml", include_str!("fixtures/git.toml"))
            .file("src/lib.rs", "")
    });
    let project = fixture_at("case");
    let mut manifest = read_manifest(&project.root().join("Cargo.toml"));
    let mut dep = InlineTable::new();
    dep.insert("git", dependency.url().as_str().into());
    dep.insert("features", Array::from_iter(["available"]).into());
    manifest["dependencies"]["git-dep"] = value(dep);
    project.change_file("Cargo.toml", &manifest.to_string());
    cargo(&project.root())
        .args(["metadata", "--format-version=1", "--all-features"])
        .assert()
        .success();
    let changed = dependency
        .read_file("Cargo.toml")
        .replace("available = []", "replacement = []");
    dependency.change_file("Cargo.toml", &changed);
    git::add(&repo);
    git::commit(&repo);
    host("update", &project).assert().success();
}

#[cargo_test]
fn caller_writer_failure_retains_earlier_writes() {
    registry::init();
    publish_packages();
    host("writer", &fixture_at("case")).assert().success();
}

#[cargo_test]
fn private_registry_checks_credentials_before_editing_the_pinned_requirement() {
    let _registry = RegistryBuilder::new()
        .alternative()
        .http_index()
        .credential_provider(&["cargo:token"])
        .auth_required()
        .build();
    Package::new("itoa", "1.0.14").alternative(true).publish();
    let consumer = project()
        .file("Cargo.toml", include_str!("fixtures/registry.toml"))
        .file("src/lib.rs", "")
        .build();
    let original = consumer.read_file("Cargo.toml");
    host("denied", &consumer)
        .env(
            "CARGO_REGISTRIES_ALTERNATIVE_TOKEN",
            "rejected-fixture-token",
        )
        .assert()
        .success();
    assert_eq!(consumer.read_file("Cargo.toml"), original);
    assert!(!consumer.root().join("Cargo.lock").exists());

    cargo(&consumer.root())
        .args(["metadata", "--format-version=1"])
        .assert()
        .success();
    let before = consumer.read_file("Cargo.lock");
    Package::new("itoa", "1.0.15").alternative(true).publish();
    host("authenticated", &consumer).assert().success();
    assert_ne!(consumer.read_file("Cargo.lock"), before);
    let manifest = read_manifest(&consumer.root().join("Cargo.toml"));
    let dependency = &manifest["dependencies"]["itoa"];
    assert_eq!(dependency["registry"].as_str(), Some("alternative"));
    assert_eq!(dependency["version"].as_str(), Some("=1.0.15"));
}

#[cargo_test]
fn per_invocation_registry_and_offline_policy_are_used() {
    let _registry = RegistryBuilder::new().http_index().build();
    publish_packages();
    let cold = RegistryBuilder::new()
        .alternative_named("cold")
        .http_index()
        .build();
    let project = fixture_at("case");
    let caller = paths::root().join("separate-invocation");
    fs::create_dir_all(caller.join(".cargo")).unwrap();
    fs::write(
        caller.join(".cargo/config.toml"),
        format!("[net]\noffline = true\n[source.crates-io]\nreplace-with = 'cold'\n[registries.cold]\nindex = {:?}\n", cold.index_url().as_str()),
    ).unwrap();
    host("offline", &project)
        .env("UPGRADE_EMBED_SECOND", caller)
        .assert()
        .success();
}

#[cargo_test]
fn parser_handles_conflicts_and_informational_output_without_a_workspace() {
    let base = UpgradeRequest::in_dir(paths::root());
    let help = upgrade::run(&base.clone().args(["--help"])).unwrap();
    assert!(
        matches!(help.informational(), Some(InformationalOutput::Help(text)) if text.contains("--exclude <DEPENDENCY>"))
    );
    assert!(help.writes().all().is_empty());

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let version = upgrade::run_with_io(
        &base.clone().args(["--version"]),
        output(&mut stdout, &mut stderr),
        None,
    )
    .unwrap();
    assert!(
        matches!(version.informational(), Some(InformationalOutput::Version(version)) if version.as_bytes() == stdout)
    );
    assert!(stderr.is_empty());

    let request = base
        .manifest_path("one/Cargo.toml")
        .args(["--manifest-path", "two/Cargo.toml"]);
    let error = upgrade::run(&request).unwrap_err();
    assert!(
        matches!(error.failure(), UpgradeFailure::Arguments(error) if error.kind() == ArgumentErrorKind::ArgumentConflict)
    );
    assert!(error.report().writes().all().is_empty());
}

// The parent supplies the Cargo test environment to this isolated host. This permits several
// calls in one process while parallel tests keep their own Cargo homes and environments.
#[test]
#[ignore = "started by a fixture test with an isolated Cargo environment"]
fn embedded_host() {
    let root = env_path("UPGRADE_EMBED_TARGET");
    let cwd = std::env::current_dir().unwrap();
    let request = breaking_upgrade(&root);
    match std::env::var("UPGRADE_EMBED_CASE").unwrap().as_str() {
        "denied" => {
            let error = upgrade::run(&UpgradeRequest::in_dir(&root).pinned(true)).unwrap_err();
            assert!(
                matches!(
                    error.failure(),
                    UpgradeFailure::Execution(ExecutionFailure::Registry {
                        declaration_key, package, ..
                    }) if declaration_key == "itoa" && package == "itoa"
                ),
                "{error:?}"
            );
            assert!(error.report().writes().all().is_empty());
        }
        "authenticated" => {
            let report = upgrade::run(&UpgradeRequest::in_dir(&root).pinned(true)).unwrap();
            assert_eq!(
                report.writes().manifests().collect::<Vec<_>>(),
                [root.join("Cargo.toml")]
            );
            assert_lockfile(&root.join("Cargo.lock"), LockfileChange::Modified, &report);
        }
        "requests" => {
            let report = upgrade::run(&request.exclude(["rkyv07"])).unwrap();
            assert_manifest_writes(&root, &report);
            assert_lockfile(&root.join("Cargo.lock"), LockfileChange::Created, &report);
            assert_pins(&root, "0.8.18", "=0.7.46", "archive_be");
            assert!(
                report
                    .decisions()
                    .iter()
                    .flat_map(|manifest| &manifest.dependencies)
                    .any(|decision| {
                        decision.declaration_key == "rkyv07"
                            && decision.package == "rkyv"
                            && decision.reason == Some(DecisionReason::Excluded)
                    })
            );
            locked_resolution(&root, ["0.7.46", "0.8.18"]);

            env_logger::try_init().unwrap();
            let second = env_path("UPGRADE_EMBED_SECOND");
            let args = [
                "--manifest-path",
                "legacy/Cargo.toml",
                "--recursive",
                "--incompatible",
                "--pinned",
                "--verbose",
                "--exclude",
                "rkyv",
            ];
            let request = UpgradeRequest::in_dir(&second).args(args);
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            let mut events = 0;
            let mut observe = |_: &UpgradeEvent<'_>| {
                assert_eq!(std::env::current_dir().unwrap(), cwd);
                events += 1;
            };
            let report = upgrade::run_with_io(
                &request,
                output(&mut stdout, &mut stderr),
                Some(&mut observe),
            )
            .unwrap();
            assert!(events > 0);
            assert!(String::from_utf8_lossy(&stdout).contains("rkyv (rkyv07)"));
            assert!(String::from_utf8_lossy(&stderr).contains("Checking"));
            assert!(!stdout.contains(&0x1b));
            assert_manifest_writes(&second, &report);
            assert_lockfile(&second.join("Cargo.lock"), LockfileChange::Created, &report);
            assert_pins(&second, "0.8.0", "=0.8.18", "alloc");
            locked_resolution(&second, ["0.8.18"]);
        }
        "lockfile" | "lockfile-env" => {
            let lock = if std::env::var_os("CARGO_RESOLVER_LOCKFILE_PATH").is_some() {
                "from-env/Cargo.lock"
            } else {
                "configured/Cargo.lock"
            };
            let snapshot = fs::read(root.join("Cargo.toml")).unwrap();
            let report = upgrade::run(&request.clone().dry_run()).unwrap();
            assert!(report.writes().all().is_empty());
            assert_eq!(fs::read(root.join("Cargo.toml")).unwrap(), snapshot);
            assert!(!root.join(lock).exists());

            let request = request.exclude(["rkyv", "rkyv07", "itoa"]);
            let report = upgrade::run(&request).unwrap();
            assert_lockfile(&root.join(lock), LockfileChange::Created, &report);
            assert_eq!(report.writes().all().len(), 1);
            assert_eq!(report.writes().manifests().count(), 0);
            assert!(report.updates().is_empty());
            assert!(!root.join("Cargo.lock").exists());
            assert!(upgrade::run(&request).unwrap().writes().all().is_empty());
        }
        "resolution" => {
            let error = upgrade::run(&request.exclude(["rkyv"])).unwrap_err();
            assert!(
                matches!(error.failure(), UpgradeFailure::Execution(ExecutionFailure::Metadata {
                stage: MetadataStage::EditedResolution,
                source: MetadataError::CargoMetadata { stderr },
                ..
            }) if stderr.contains("rkyv") && stderr.contains("archive_be"))
            );
            assert_manifest_writes(&root, error.report());
            assert_lockfile(
                &root.join("Cargo.lock"),
                LockfileChange::Created,
                error.report(),
            );
            assert_pins(&root, "0.8.0", "=0.8.18", "archive_be");
        }
        "update" => {
            let error = upgrade::run(&request.exclude(["rkyv07"])).unwrap_err();
            let UpgradeFailure::Execution(ExecutionFailure::UpdateExit { update, .. }) =
                error.failure()
            else {
                panic!("{error:#?}");
            };
            assert_eq!(update.kind, UpdateKind::Git);
            assert_eq!(update.packages.len(), 1);
            assert!(update.packages[0].repr.starts_with("git+"));
            let process = update.output.as_ref().unwrap();
            assert!(!process.status.success());
            assert!(String::from_utf8_lossy(&process.stderr).contains("available"));
            assert_manifest_writes(&root, error.report());
            assert_lockfile(
                &root.join("Cargo.lock"),
                LockfileChange::Modified,
                error.report(),
            );
            assert_pins(&root, "0.8.18", "=0.7.46", "archive_be");
        }
        "writer" => verify_writer_failure(&root, &request.exclude(["rkyv07"])),
        "offline" => {
            upgrade::run(&request.exclude(["rkyv07"])).unwrap();
            let caller = env_path("UPGRADE_EMBED_SECOND");
            let request = UpgradeRequest::in_dir(caller).manifest_path(root.join("Cargo.toml"));
            let mut discovered = false;
            let error = upgrade::run_with_observer(&request, |event| {
                assert_eq!(std::env::current_dir().unwrap(), cwd);
                discovered |= matches!(
                    event,
                    UpgradeEvent::Resolving(MetadataStage::WorkspaceDiscovery)
                );
            })
            .unwrap_err();
            assert!(discovered);
            assert!(
                matches!(error.failure(), UpgradeFailure::Execution(ExecutionFailure::Registry { source, .. }) if format!("{source:#}").contains("while offline"))
            );
            assert!(matches!(
                error.report().initial_resolution_failure(),
                Some(MetadataError::CargoMetadata { .. })
            ));
            assert!(error.report().writes().all().is_empty());
        }
        case => panic!("unexpected case {case}"),
    }
    assert_eq!(std::env::current_dir().unwrap(), cwd);
}

fn verify_writer_failure(root: &Path, request: &UpgradeRequest) {
    let manifest_paths = [root.join("Cargo.toml"), root.join("legacy/Cargo.toml")];
    let originals = manifest_paths
        .each_ref()
        .map(|path| fs::read(path).unwrap());
    let checks = Cell::new(0);
    let mut stderr = FailOnSecondManifest(&checks);
    let mut seen = |event: &UpgradeEvent<'_>| {
        if matches!(event, UpgradeEvent::Checking { .. }) {
            checks.set(checks.get() + 1);
        }
    };
    let error = upgrade::run_with_io(
        request,
        output(&mut Vec::new(), &mut stderr),
        Some(&mut seen),
    )
    .unwrap_err();
    assert!(
        matches!(error.failure(), UpgradeFailure::Execution(ExecutionFailure::Output { source, .. }) if source.kind() == io::ErrorKind::BrokenPipe)
    );
    let changed: Vec<_> = manifest_paths
        .iter()
        .zip(originals)
        .filter_map(|(path, before)| (fs::read(path).unwrap() != before).then_some(path.as_path()))
        .collect();
    assert_eq!(changed.len(), 1);
    assert_eq!(
        error.report().writes().manifests().collect::<Vec<_>>(),
        changed
    );
    assert_lockfile(
        &root.join("Cargo.lock"),
        LockfileChange::Created,
        error.report(),
    );
}

struct FailOnSecondManifest<'a>(&'a Cell<usize>);

impl Write for FailOnSecondManifest<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.get() >= 2 {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn output<'a>(stdout: &'a mut dyn Write, stderr: &'a mut dyn Write) -> UpgradeIo<'a> {
    UpgradeIo {
        stdout,
        stderr,
        stdout_is_terminal: false,
        stderr_is_terminal: false,
    }
}

fn env_path(key: &str) -> PathBuf {
    dunce::canonicalize(std::env::var_os(key).unwrap()).unwrap()
}

fn breaking_upgrade(root: &Path) -> UpgradeRequest {
    UpgradeRequest::in_dir(root)
        .manifest_path("legacy/Cargo.toml")
        .recursive(true)
        .incompatible(true)
        .pinned(true)
}

fn read_manifest(path: &Path) -> DocumentMut {
    fs::read_to_string(path).unwrap().parse().unwrap()
}

fn assert_manifest_writes(root: &Path, report: &UpgradeReport) {
    let expected = BTreeSet::from([root.join("Cargo.toml"), root.join("legacy/Cargo.toml")]);
    assert_eq!(
        report
            .writes()
            .manifests()
            .map(Path::to_path_buf)
            .collect::<BTreeSet<_>>(),
        expected
    );
    assert!(
        expected
            .into_iter()
            .all(|path| report.writes().all().contains(&WrittenPath {
                path,
                kind: WrittenPathKind::Manifest
            }))
    );
    assert_eq!(report.writes().all().len(), 3);
}

fn assert_lockfile(path: &Path, change: LockfileChange, report: &UpgradeReport) {
    let entry = WrittenPath {
        path: path.to_owned(),
        kind: WrittenPathKind::Lockfile(change),
    };
    assert!(
        report.lockfile_observation_errors().is_empty(),
        "{report:#?}"
    );
    assert_eq!(report.writes().lockfile(), Some(&entry));
    assert!(report.writes().all().contains(&entry));
    assert!(path.is_file());
}

fn assert_pins(root: &Path, canonical: &str, alias: &str, feature: &str) {
    let manifest = read_manifest(&root.join("Cargo.toml"));
    let deps = &manifest["workspace"]["dependencies"];
    assert_eq!(deps["rkyv"].as_str(), Some(canonical));
    assert_eq!(deps["rkyv07"]["package"].as_str(), Some("rkyv"));
    assert_eq!(deps["rkyv07"]["version"].as_str(), Some(alias));
    let features = deps["rkyv07"]["features"].as_array().unwrap();
    assert_eq!(
        features
            .iter()
            .map(|feature| feature.as_str().unwrap())
            .collect::<Vec<_>>(),
        [feature]
    );
    let member = read_manifest(&root.join("legacy/Cargo.toml"));
    assert_eq!(
        member["dependencies"]["rkyv07"]["workspace"].as_bool(),
        Some(true)
    );
    assert_eq!(member["dependencies"]["itoa"].as_str(), Some("=1.0.15"));
}

fn cargo(root: &Path) -> snapbox::cmd::Command {
    snapbox::cmd::Command::new(env!("CARGO"))
        .test_env()
        .current_dir(root)
}

fn locked_resolution<const N: usize>(root: &Path, expected_rkyv: [&str; N]) {
    let result = std::process::Command::new(env!("CARGO"))
        .current_dir(root)
        .args([
            "metadata",
            "--format-version=1",
            "--all-features",
            "--locked",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let metadata =
        cargo_metadata::MetadataCommand::parse(std::str::from_utf8(&result.stdout).unwrap())
            .unwrap();
    assert!(metadata.resolve.is_some());
    let rkyv: BTreeSet<_> = metadata
        .packages
        .iter()
        .filter(|package| package.name.as_str() == "rkyv")
        .map(|package| package.version.to_string())
        .collect();
    assert_eq!(rkyv, expected_rkyv.into_iter().map(str::to_owned).collect());
}
