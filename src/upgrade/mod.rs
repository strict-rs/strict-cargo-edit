//! Shared implementation of the dependency upgrade command.

mod args;
mod render;
mod report;
mod workspace;

use std::collections::BTreeSet;
use std::io;
use std::path::Path;

use indexmap::IndexMap;
use semver::{Op, VersionReq};

use crate::{
    CertsSource, CrateSpec, Dependency, IndexCache, LocalManifest, RustVersion, Source,
    find_compatible_version, find_latest_version, set_dep_version, upgrade_requirement,
};

pub use args::{UpgradeArgs, parse};
pub use cargo_metadata::Error as MetadataError;
pub use clap::{Error as ArgumentError, error::ErrorKind as ArgumentErrorKind};
pub use render::Renderer;
use report::emit;
pub use report::{
    CargoUpdate, DecisionReason, DependencyDecision, ExecutionError, ExecutionReport, Failure,
    LocateFailure, LockfileChange, LockfileObservationError, ManifestDecisions, ManifestStage,
    MetadataStage, UpdateKind, UpgradeEvent, Warning, WrittenPath, WrittenPathKind,
};
pub use workspace::ChildOutput;
use workspace::{Lockfile, UpdateTargets, Workspace};

use DecisionReason as Reason;

pub fn execute(
    args: &UpgradeArgs,
    directory: &Path,
    child_output: ChildOutput,
    mut observer: impl FnMut(UpgradeEvent<'_>) -> io::Result<()>,
) -> Result<ExecutionReport, ExecutionError> {
    let mut report = ExecutionReport::default();
    match execute_inner(args, directory, child_output, &mut report, &mut observer) {
        Ok(()) => Ok(report),
        Err(failure) => Err(ExecutionError {
            failure,
            report: Box::new(report),
        }),
    }
}

fn execute_inner(
    args: &UpgradeArgs,
    directory: &Path,
    child_output: ChildOutput,
    report: &mut ExecutionReport,
    observer: &mut impl FnMut(UpgradeEvent<'_>) -> io::Result<()>,
) -> Result<(), Failure> {
    let directory =
        dunce::canonicalize(directory).map_err(|source| Failure::Directory { source })?;
    let workspace = Workspace {
        manifest: args.manifest_path.as_ref().map(|path| directory.join(path)),
        directory,
        child_output,
    };
    let read_only = args.locked || args.dry_run;
    let mut lockfile = if read_only {
        None
    } else {
        Lockfile::locate(&workspace, report)
    };
    let metadata = workspace.discover(read_only, lockfile.as_mut(), report, observer)?;
    upgrade_manifests(
        args,
        workspace,
        &metadata,
        lockfile.as_mut(),
        report,
        observer,
    )?;
    if !args.dry_run
        && !report
            .writes
            .iter()
            .any(|write| write.kind == WrittenPathKind::Manifest)
        && let Some(source) = report.initial_resolution_failure.take()
    {
        return Err(Failure::Metadata {
            stage: MetadataStage::InitialResolution,
            source,
        });
    }
    Ok(())
}

fn upgrade_manifests(
    args: &UpgradeArgs,
    mut workspace: Workspace,
    metadata: &cargo_metadata::Metadata,
    lockfile: Option<&mut Lockfile>,
    report: &mut ExecutionReport,
    observer: &mut impl FnMut(UpgradeEvent<'_>) -> io::Result<()>,
) -> Result<(), Failure> {
    let mut index = IndexCache::in_dir(
        CertsSource::Native,
        &workspace.directory,
        workspace.index_refresh(),
    );
    let root_manifest_path = metadata.workspace_root.as_std_path().join("Cargo.toml");
    let manifests = metadata.workspace_packages();
    let mut manifests = manifests
        .into_iter()
        .map(|p| {
            let rust_version = if args.rust_version.is_some() {
                args.rust_version
            } else if args.ignore_rust_version {
                None
            } else {
                p.rust_version.as_ref().map(RustVersion::from)
            };

            (
                p.name.to_string(),
                p.manifest_path.as_std_path().to_owned(),
                rust_version,
            )
        })
        .collect::<Vec<_>>();
    if !manifests.iter().any(|(_, p, _)| *p == root_manifest_path) {
        let workspace_rust_version = manifests
            .iter()
            .map(|(_, _, msrv)| *msrv)
            .min_by_key(|msrv| msrv.unwrap_or(RustVersion::MAX))
            .flatten();
        manifests.insert(
            0,
            (
                "virtual workspace".to_owned(),
                root_manifest_path.clone(),
                workspace_rust_version,
            ),
        );
    }

    let selected_dependencies = args
        .package
        .iter()
        .map(|name| {
            let spec = CrateSpec::resolve(name).map_err(|source| Failure::PackageSelector {
                selector: name.clone(),
                source,
            })?;
            Ok((spec.name, spec.version_req))
        })
        .collect::<Result<IndexMap<_, Option<_>>, Failure>>()?;
    let mut processed_keys = BTreeSet::new();

    let mut modified_crates = BTreeSet::new();
    let mut git_crates = BTreeSet::new();
    let mut pinned_present = false;
    let mut incompatible_present = false;
    for (pkg_name, manifest_path, rust_version) in manifests {
        let manifest_error = |stage, source| Failure::Manifest {
            path: manifest_path.clone(),
            stage,
            source,
        };
        let mut manifest = LocalManifest::try_new(&manifest_path)
            .map_err(|source| manifest_error(ManifestStage::Read, source))?;
        let mut crate_modified = false;
        emit(
            observer,
            UpgradeEvent::Checking {
                manifest: &manifest_path,
                package: &pkg_name,
            },
        )?;
        let decisions_index = report.decisions.len();
        report.decisions.push(ManifestDecisions {
            manifest: manifest_path.clone(),
            dependencies: Vec::new(),
        });
        let decisions = &mut report.decisions[decisions_index];
        for dep_table in manifest.get_dependency_tables_mut() {
            for (dep_key, dep_item) in dep_table.iter_mut() {
                let mut reason = None;

                let dep_key = dep_key.get();
                let dependency = match Dependency::from_toml(&manifest_path, dep_key, dep_item) {
                    Ok(dependency) => dependency,
                    Err(source) => {
                        let warning = Warning::UnsupportedEntry {
                            manifest: manifest_path.clone(),
                            declaration_key: dep_key.to_owned(),
                            source,
                        };
                        let index = report.warnings.len();
                        report.warnings.push(warning);
                        emit(observer, UpgradeEvent::Warning(&report.warnings[index]))?;
                        continue;
                    }
                };
                processed_keys.insert(dependency.name.clone());
                if !selected_dependencies.is_empty()
                    && !selected_dependencies.contains_key(&dependency.name)
                {
                    reason.get_or_insert(Reason::Excluded);
                }
                if dependency_is_excluded(&dependency, &args.exclude) {
                    reason.get_or_insert(Reason::Excluded);
                }
                let old_version_req = match dependency.version() {
                    Some(version_req) => version_req.to_owned(),
                    None => {
                        let maybe_reason = match dependency.source() {
                            Some(Source::Git(_)) => {
                                if reason.is_none() {
                                    git_crates.insert(dependency.name.clone());
                                }
                                Some(Reason::GitSource)
                            }
                            Some(Source::Path(_)) => Some(Reason::PathSource),
                            Some(Source::Workspace(_)) | Some(Source::Registry(_)) | None => None,
                        };
                        if let Some(maybe_reason) = maybe_reason {
                            reason.get_or_insert(maybe_reason);
                            decisions.dependencies.push(DependencyDecision {
                                declaration_key: dep_key.to_owned(),
                                renamed: dependency.rename.is_some(),
                                package: dependency.name,
                                old_version_req: None,
                                compatible_version: None,
                                latest_version: None,
                                new_version_req: None,
                                reason,
                            });
                        } else {
                            let warning = Warning::UnsupportedSource {
                                manifest: manifest_path.clone(),
                                declaration_key: dep_key.to_owned(),
                                source: dependency.source,
                            };
                            let index = report.warnings.len();
                            report.warnings.push(warning);
                            emit(observer, UpgradeEvent::Warning(&report.warnings[index]))?;
                        }
                        continue;
                    }
                };

                let (latest_compatible, latest_incompatible) = if dependency
                    .source
                    .as_ref()
                    .and_then(|s| s.as_registry())
                    .is_some()
                {
                    let krate = index
                        .registry_krate(dependency.registry(), &dependency.name)
                        .map_err(|source| Failure::Registry {
                            manifest: manifest_path.clone(),
                            declaration_key: dep_key.to_owned(),
                            package: dependency.name.clone(),
                            source,
                        })?;
                    let versions = krate
                        .as_ref()
                        .map(|k| k.versions.as_slice())
                        .unwrap_or_default();
                    let is_prerelease = old_version_req.contains('-');

                    let latest_compatible = VersionReq::parse(&old_version_req)
                        .ok()
                        .and_then(|old_version_req| {
                            find_compatible_version(versions, &old_version_req, rust_version)
                        })
                        .map(|d| {
                            d.version()
                                .expect("registry packages always have a version")
                                .to_owned()
                        });

                    let latest_version = find_latest_version(versions, is_prerelease, rust_version)
                        .map(|d| {
                            d.version()
                                .expect("registry packages always have a version")
                                .to_owned()
                        });

                    let latest_incompatible = if latest_version != latest_compatible {
                        latest_version
                    } else {
                        // Its compatible
                        None
                    };
                    (latest_compatible, latest_incompatible)
                } else {
                    (None, None)
                };

                let is_pinned_dep = dependency.rename.is_some() || is_pinned_req(&old_version_req);

                let mut new_version_req = if reason.is_some() {
                    Some(old_version_req.clone())
                } else {
                    None
                };

                if new_version_req.is_none()
                    && let Some(Some(explicit_version_req)) =
                        selected_dependencies.get(&dependency.name)
                {
                    if is_pinned_dep && !args.pinned.as_bool() {
                        // `--pinned` is required in case the user meant an unpinned version
                        // in the dependency tree
                        reason.get_or_insert(Reason::Pinned);
                        pinned_present = true;
                    } else {
                        new_version_req = Some(explicit_version_req.to_owned());
                    }
                }

                if new_version_req.is_none()
                    && let Some(latest_incompatible) = &latest_incompatible
                {
                    let new_version: semver::Version =
                        latest_incompatible
                            .parse()
                            .map_err(|source: semver::Error| {
                                manifest_error(ManifestStage::Edit, source.into())
                            })?;
                    let req_candidate = match upgrade_requirement(&old_version_req, &new_version) {
                        Ok(Some(version_req)) => Some(version_req),
                        Err(_) => {
                            // Didn't know how to preserve existing format, so abandon it
                            Some(latest_incompatible.clone())
                        }
                        _ => {
                            // Already at latest
                            None
                        }
                    };

                    if req_candidate.is_some() {
                        if is_pinned_dep && !args.pinned.as_bool() {
                            // `--pinned` is required for incompatible upgrades
                            reason.get_or_insert(Reason::Pinned);
                            pinned_present = true;
                        } else if !args.incompatible.as_bool() && !is_pinned_dep {
                            // `--incompatible` is required for non-pinned deps
                            reason.get_or_insert(Reason::Incompatible);
                            incompatible_present = true;
                        } else {
                            new_version_req = req_candidate;
                        }
                    }
                }

                if new_version_req.is_none()
                    && let Some(latest_compatible) = &latest_compatible
                {
                    // Compatible upgrades are allowed for pinned
                    let new_version: semver::Version =
                        latest_compatible.parse().map_err(|source: semver::Error| {
                            manifest_error(ManifestStage::Edit, source.into())
                        })?;
                    let req_candidate = match upgrade_requirement(&old_version_req, &new_version) {
                        Ok(Some(version_req)) => Some(version_req),
                        Err(_) => {
                            // Do not change syntax for compatible upgrades
                            Some(old_version_req.clone())
                        }
                        _ => {
                            // Already at latest
                            None
                        }
                    };

                    if req_candidate.is_some() {
                        if !args.compatible.as_bool() {
                            reason.get_or_insert(Reason::Compatible);
                        } else {
                            new_version_req = req_candidate;
                        }
                    }
                }

                let new_version_req = new_version_req.unwrap_or_else(|| old_version_req.clone());

                if new_version_req == old_version_req {
                    reason.get_or_insert(Reason::Latest);
                } else {
                    set_dep_version(dep_item, &new_version_req)
                        .map_err(|source| manifest_error(ManifestStage::Edit, source))?;
                    crate_modified = true;
                    modified_crates.insert(dependency.name.clone());
                }

                let compatible_version = latest_compatible;
                let latest_version = latest_incompatible.or_else(|| compatible_version.clone());
                decisions.dependencies.push(DependencyDecision {
                    declaration_key: dep_key.to_owned(),
                    renamed: dependency.rename.is_some(),
                    package: dependency.name,
                    old_version_req: Some(old_version_req),
                    compatible_version,
                    latest_version,
                    new_version_req: Some(new_version_req),
                    reason,
                });
            }
        }
        emit(observer, UpgradeEvent::Decisions(decisions))?;
        if !args.dry_run && !args.locked && crate_modified {
            manifest
                .write()
                .map_err(|source| manifest_error(ManifestStage::Write, source))?;
            report.writes.push(WrittenPath {
                path: manifest_path,
                kind: WrittenPathKind::Manifest,
            });
        }
    }

    if !modified_crates.is_empty() && args.locked {
        return Err(Failure::Locked);
    }
    let targets = UpdateTargets {
        selected: selected_dependencies,
        modified: modified_crates,
        git: git_crates,
    };
    if report
        .writes
        .iter()
        .any(|write| write.kind == WrittenPathKind::Manifest)
    {
        workspace.manifest = Some(root_manifest_path);
        workspace.update_lockfile(args, &targets, lockfile, report, observer)?;
    }

    let packages = targets
        .selected
        .keys()
        .filter(|k| !processed_keys.contains(k.as_str()))
        .cloned()
        .collect::<Vec<_>>();
    if !packages.is_empty() {
        return Err(Failure::MissingSelectors { packages });
    }

    emit(
        observer,
        UpgradeEvent::Hints {
            pinned: pinned_present,
            incompatible: incompatible_present,
            dry_run: args.dry_run,
        },
    )
}

fn dependency_is_excluded(dependency: &Dependency, excluded_declaration_keys: &[String]) -> bool {
    excluded_declaration_keys
        .iter()
        .any(|excluded_key| excluded_key == dependency.toml_key())
}

fn is_pinned_req(old_version_req: &str) -> bool {
    if let Ok(version_req) = VersionReq::parse(old_version_req) {
        version_req.comparators.iter().any(|comparator| {
            matches!(
                comparator.op,
                Op::Exact | Op::Less | Op::LessEq | Op::Wildcard
            )
        })
    } else {
        false
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn dependency_exclusion_uses_manifest_declaration_keys() {
        let canonical = Dependency::new("foo");
        let special = Dependency::new("foo").set_rename("special-foo");
        let legacy = Dependency::new("foo").set_rename("legacy-foo");

        let special_only = vec!["special-foo".to_owned()];
        assert!(!dependency_is_excluded(&canonical, &special_only));
        assert!(dependency_is_excluded(&special, &special_only));
        assert!(!dependency_is_excluded(&legacy, &special_only));

        let canonical_only = vec!["foo".to_owned()];
        assert!(dependency_is_excluded(&canonical, &canonical_only));
        assert!(!dependency_is_excluded(&special, &canonical_only));
        assert!(!dependency_is_excluded(&legacy, &canonical_only));

        let repeated = vec!["foo".to_owned(), "legacy-foo".to_owned()];
        assert!(dependency_is_excluded(&canonical, &repeated));
        assert!(!dependency_is_excluded(&special, &repeated));
        assert!(dependency_is_excluded(&legacy, &repeated));
    }

    #[test]
    fn exact_is_pinned_req() {
        let req = "=3";
        assert!(is_pinned_req(req));
    }

    #[test]
    fn less_than_is_pinned_req() {
        let req = "<3";
        assert!(is_pinned_req(req));
    }

    #[test]
    fn less_than_equal_is_pinned_req() {
        let req = "<=3";
        assert!(is_pinned_req(req));
    }

    #[test]
    fn minor_wildcard_is_pinned_req() {
        let req = "3.*";
        assert!(is_pinned_req(req));
    }

    #[test]
    fn major_wildcard_is_not_pinned() {
        let req = "*";
        assert!(!is_pinned_req(req));
    }

    #[test]
    fn greater_than_is_not_pinned() {
        let req = ">3";
        assert!(!is_pinned_req(req));
    }

    #[test]
    fn greater_than_equal_is_not_pinned() {
        let req = ">=3";
        assert!(!is_pinned_req(req));
    }

    #[test]
    fn caret_is_not_pinned() {
        let req = "^3";
        assert!(!is_pinned_req(req));
    }

    #[test]
    fn default_is_not_pinned() {
        let req = "3";
        assert!(!is_pinned_req(req));
    }
}
