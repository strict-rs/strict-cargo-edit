use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use anyhow::Context as _;
use cargo_edit::{CargoResult, shell_status};
use cargo_metadata::{CargoOpt, Metadata, MetadataCommand, PackageId};
use indexmap::IndexMap;
use semver::{Op, VersionReq};

fn metadata_command(manifest: Option<&Path>, locked: bool) -> MetadataCommand {
    let mut command = MetadataCommand::new();
    if let Some(manifest) = manifest {
        command.manifest_path(manifest);
    }
    command.features(CargoOpt::AllFeatures);
    if locked {
        command.other_options(vec!["--locked".to_owned()]);
    }
    command
}

/// Even a broken dependency graph can contain manifests that an upgrade can repair.
pub(super) fn discover_workspace(
    manifest: Option<&Path>,
    locked: bool,
) -> CargoResult<(Metadata, Option<cargo_metadata::Error>)> {
    let mut command = metadata_command(manifest, locked);
    match command.exec() {
        Ok(metadata) => Ok((metadata, None)),
        Err(resolution) => match command.no_deps().exec() {
            Ok(members) => Ok((members, Some(resolution))),
            Err(discovery) => Err(with_metadata_failure(
                resolution.into(),
                "workspace-only discovery with `--no-deps`",
                discovery,
            )),
        },
    }
}

struct MetadataFailure {
    operation: &'static str,
    error: cargo_metadata::Error,
    same_diagnostic: bool,
}

impl std::fmt::Display for MetadataFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.same_diagnostic {
            write!(
                f,
                "{} also failed with the same Cargo diagnostic",
                self.operation
            )
        } else {
            write!(f, "{} also failed: {}", self.operation, self.error)
        }
    }
}

/// Keep both native errors, while showing identical Cargo diagnostics only once.
pub(super) fn with_metadata_failure(
    primary: anyhow::Error,
    operation: &'static str,
    additional: cargo_metadata::Error,
) -> anyhow::Error {
    let same_diagnostic = matches!((primary.downcast_ref(), &additional),
        (Some(cargo_metadata::Error::CargoMetadata { stderr: first }), cargo_metadata::Error::CargoMetadata { stderr: second }) if first == second);
    primary.context(MetadataFailure {
        operation,
        error: additional,
        same_diagnostic,
    })
}

pub(super) fn update_lockfile(
    manifest: &Path,
    selected: &IndexMap<String, Option<String>>,
    modified: &BTreeSet<String>,
    git: &BTreeSet<String>,
    compatible: bool,
    recursive: bool,
) -> CargoResult<()> {
    let mut metadata = metadata_command(Some(manifest), false)
        .exec()
        .context("failed to resolve the edited workspace")?;
    let precise: BTreeMap<_, _> = selected
        .iter()
        .filter_map(|(name, requirement)| {
            let requirement = VersionReq::parse(requirement.as_deref()?).ok()?;
            let version = precise_version(&requirement)?;
            Some((name.as_str(), (requirement, version)))
        })
        .collect();

    // Cargo may initially lock a newer compatible release than an explicit request.
    for (name, (requirement, version)) in &precise {
        let packages: Vec<_> = metadata
            .packages
            .iter()
            .filter(|p| p.name.as_str() == *name && requirement.matches(&p.version))
            .map(|p| p.id.clone())
            .collect();
        for package in &packages {
            if metadata.packages.iter().any(|p| &p.id == package) {
                run_update(
                    manifest,
                    &mut metadata,
                    std::slice::from_ref(package),
                    Update::Precise(version),
                )?;
            }
        }
    }
    if compatible && !git.is_empty() {
        shell_status("Upgrading", "git dependencies")?;
        let packages: Vec<_> = metadata
            .packages
            .iter()
            .filter(|p| {
                git.contains(p.name.as_str())
                    && p.source
                        .as_ref()
                        .is_some_and(|s| s.repr.starts_with("git+"))
            })
            .map(|p| p.id.clone())
            .collect();
        run_update(manifest, &mut metadata, &packages, Update::Git)?;
    }
    if recursive {
        shell_status("Upgrading", "recursive dependencies")?;
        let packages: Vec<_> = metadata
            .packages
            .iter()
            .filter(|p| {
                modified.contains(p.name.as_str()) && !precise.contains_key(p.name.as_str())
            })
            .map(|p| p.id.clone())
            .collect();
        run_update(manifest, &mut metadata, &packages, Update::Recursive)?;
    }
    Ok(())
}

enum Update<'a> {
    Precise(&'a str),
    Git,
    Recursive,
}

fn run_update(
    manifest: &Path,
    metadata: &mut Metadata,
    packages: &[PackageId],
    update: Update<'_>,
) -> CargoResult<()> {
    // Without a package selector Cargo updates the entire workspace.
    if packages.is_empty() {
        return Ok(());
    }
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command.arg("update").arg("--manifest-path").arg(manifest);
    for package in packages {
        command.arg("--package").arg(&package.repr);
    }
    match update {
        Update::Precise(version) => {
            command.arg("--precise").arg(version);
            log::trace!("Running {command:?}");
            let output = command
                .output()
                .context("failed to lock to precise version")?;
            if !output.status.success() {
                anyhow::bail!(
                    "failed to lock to {version} ({}): {}",
                    output.status,
                    String::from_utf8_lossy(&output.stderr)
                );
            }
        }
        Update::Git | Update::Recursive => {
            if matches!(update, Update::Recursive) {
                command.arg("--recursive");
            }
            log::trace!("Running {command:?}");
            let status = command.status().context("failed to run cargo update")?;
            if !status.success() {
                anyhow::bail!("cargo update failed ({status})");
            }
        }
    }
    *metadata = metadata_command(Some(manifest), true)
        .exec()
        .context("failed to resolve the updated lockfile")?;
    Ok(())
}

fn precise_version(version_req: &VersionReq) -> Option<String> {
    version_req
        .comparators
        .iter()
        .filter(|c| {
            matches!(
                c.op,
                Op::Exact | Op::GreaterEq | Op::LessEq | Op::Tilde | Op::Caret | Op::Wildcard
            )
        })
        .filter_map(|c| {
            Some(semver::Version {
                major: c.major,
                minor: c.minor?,
                patch: c.patch?,
                pre: c.pre.clone(),
                build: Default::default(),
            })
        })
        .max()
        .map(|v| v.to_string())
}
