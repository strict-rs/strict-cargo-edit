use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use cargo_metadata::{CargoOpt, Metadata, MetadataCommand, PackageId};
use indexmap::IndexMap;
use semver::{Op, VersionReq};

use crate::registry::RegistryConfig;

use super::report::emit;
use super::{
    CargoUpdate, ExecutionReport, Failure, LocateFailure, LockfileChange, LockfileObservationError,
    MetadataStage, UpdateKind, UpgradeArgs, UpgradeEvent, WrittenPath, WrittenPathKind,
};

#[derive(Debug, Clone, Copy)]
pub enum ChildOutput {
    Capture,
    Inherit,
}

pub(super) struct Workspace {
    pub directory: PathBuf,
    pub manifest: Option<PathBuf>,
    pub child_output: ChildOutput,
}

impl Workspace {
    fn command(&self, subcommand: &str) -> Command {
        let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        command.arg(subcommand).current_dir(&self.directory);
        if let Some(manifest) = &self.manifest {
            command.arg("--manifest-path").arg(manifest);
        }
        command
    }

    /// Ask Cargo to refresh authenticated index entries without committing a new resolution.
    pub(super) fn index_refresh(&self) -> Command {
        let mut command = self.command("update");
        command.arg("--dry-run");
        command
    }

    fn metadata_command(&self, locked: bool) -> MetadataCommand {
        let mut command = MetadataCommand::new();
        command.current_dir(&self.directory);
        if let Some(manifest) = &self.manifest {
            command.manifest_path(manifest);
        }
        command.features(CargoOpt::AllFeatures);
        if locked {
            command.other_options(vec!["--locked".to_owned()]);
        }
        command
    }

    pub(super) fn discover(
        &self,
        locked: bool,
        lockfile: Option<&mut Lockfile>,
        report: &mut ExecutionReport,
        observer: &mut impl FnMut(UpgradeEvent<'_>) -> io::Result<()>,
    ) -> Result<Metadata, Failure> {
        let mut command = self.metadata_command(locked);
        emit(
            observer,
            UpgradeEvent::Resolving(MetadataStage::InitialResolution),
        )?;
        let initial = command.exec();
        if let Some(lockfile) = lockfile {
            lockfile.observe(report);
        }
        match initial {
            Ok(metadata) => Ok(metadata),
            Err(resolution) => {
                // Workspace-only metadata can find manifests whose graph needs repair.
                if let Err(error) = emit(
                    observer,
                    UpgradeEvent::Resolving(MetadataStage::WorkspaceDiscovery),
                ) {
                    report.initial_resolution_failure = Some(resolution);
                    return Err(error);
                }
                match command.no_deps().exec() {
                    Ok(metadata) => {
                        report.initial_resolution_failure = Some(resolution);
                        Ok(metadata)
                    }
                    Err(discovery) => Err(Failure::WorkspaceDiscovery {
                        resolution,
                        discovery,
                    }),
                }
            }
        }
    }

    pub(super) fn update_lockfile(
        &self,
        args: &UpgradeArgs,
        targets: &UpdateTargets,
        mut lockfile: Option<&mut Lockfile>,
        report: &mut ExecutionReport,
        observer: &mut impl FnMut(UpgradeEvent<'_>) -> io::Result<()>,
    ) -> Result<(), Failure> {
        emit(
            observer,
            UpgradeEvent::Resolving(MetadataStage::EditedResolution),
        )?;
        let resolved = self.metadata_command(false).exec();
        if let Some(lockfile) = lockfile.as_deref_mut() {
            lockfile.observe(report);
        }
        let mut metadata = resolved.map_err(|source| Failure::Metadata {
            stage: MetadataStage::EditedResolution,
            source,
        })?;
        let precise: BTreeMap<_, _> = targets
            .selected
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
            for package in packages {
                if metadata.packages.iter().any(|p| p.id == package) {
                    metadata = self.run_update(
                        metadata,
                        vec![package],
                        UpdateKind::Precise {
                            version: version.clone(),
                        },
                        lockfile.as_deref_mut(),
                        report,
                        observer,
                    )?;
                }
            }
        }
        let compatible = args.compatible.as_bool();
        if compatible && !targets.git.is_empty() {
            let packages = metadata
                .packages
                .iter()
                .filter(|p| {
                    targets.git.contains(p.name.as_str())
                        && p.source
                            .as_ref()
                            .is_some_and(|s| s.repr.starts_with("git+"))
                })
                .map(|p| p.id.clone())
                .collect();
            metadata = self.run_update(
                metadata,
                packages,
                UpdateKind::Git,
                lockfile.as_deref_mut(),
                report,
                observer,
            )?;
        }
        if args.recursive.unwrap_or(compatible) {
            let packages = metadata
                .packages
                .iter()
                .filter(|p| {
                    targets.modified.contains(p.name.as_str())
                        && !precise.contains_key(p.name.as_str())
                })
                .map(|p| p.id.clone())
                .collect();
            self.run_update(
                metadata,
                packages,
                UpdateKind::Recursive,
                lockfile,
                report,
                observer,
            )?;
        }
        Ok(())
    }

    fn run_update(
        &self,
        metadata: Metadata,
        packages: Vec<PackageId>,
        kind: UpdateKind,
        lockfile: Option<&mut Lockfile>,
        report: &mut ExecutionReport,
        observer: &mut impl FnMut(UpgradeEvent<'_>) -> io::Result<()>,
    ) -> Result<Metadata, Failure> {
        emit(
            observer,
            UpgradeEvent::Updating {
                kind: &kind,
                packages: &packages,
            },
        )?;
        // Without package selectors Cargo updates the entire workspace.
        if packages.is_empty() {
            return Ok(metadata);
        }
        let mut command = self.command("update");
        for package in &packages {
            command.arg("--package").arg(&package.repr);
        }
        match &kind {
            UpdateKind::Precise { version } => {
                command.arg("--precise").arg(version);
            }
            UpdateKind::Recursive => {
                command.arg("--recursive");
            }
            UpdateKind::Git => {}
        }
        log::trace!("Running {command:?}");
        let execution = if matches!(self.child_output, ChildOutput::Capture)
            || matches!(kind, UpdateKind::Precise { .. })
        {
            command.output().map(|output| (output.status, Some(output)))
        } else {
            command.status().map(|status| (status, None))
        };
        if let Some(lockfile) = lockfile {
            lockfile.observe(report);
        }
        let (status, output) = match execution {
            Ok(result) => result,
            Err(source) => {
                return Err(Failure::UpdateExecution {
                    kind,
                    packages,
                    source,
                });
            }
        };
        let update = CargoUpdate {
            kind,
            packages,
            status,
            output,
        };
        if !status.success() {
            // Retain the failed execution even if replaying its output also fails.
            report.update_output_error = observer(UpgradeEvent::Updated(&update)).err();
            return Err(Failure::UpdateExit { update });
        }
        let index = report.updates.len();
        report.updates.push(update);
        emit(observer, UpgradeEvent::Updated(&report.updates[index]))?;
        emit(
            observer,
            UpgradeEvent::Resolving(MetadataStage::UpdatedLockfile),
        )?;
        self.metadata_command(true)
            .exec()
            .map_err(|source| Failure::Metadata {
                stage: MetadataStage::UpdatedLockfile,
                source,
            })
    }

    fn locate_root(&self) -> Result<PathBuf, LocateFailure> {
        let output = self
            .command("locate-project")
            .args(["--workspace", "--message-format", "plain"])
            .output()
            .map_err(LocateFailure::Execute)?;
        if !output.status.success() {
            return Err(LocateFailure::Exit(output));
        }
        let Ok(manifest) = std::str::from_utf8(&output.stdout) else {
            return Err(LocateFailure::InvalidOutput { output });
        };
        let path = Path::new(manifest.trim_end_matches(['\r', '\n']));
        if !path.is_absolute() || path.file_name().is_none() {
            return Err(LocateFailure::InvalidOutput { output });
        }
        Ok(path.with_file_name(""))
    }
}

pub(super) struct UpdateTargets {
    pub selected: IndexMap<String, Option<String>>,
    pub modified: BTreeSet<String>,
    pub git: BTreeSet<String>,
}

pub(super) struct Lockfile {
    path: PathBuf,
    // Outer None means there is no readable baseline. Inner None means the file was absent.
    previous: Option<Option<Vec<u8>>>,
}

impl Lockfile {
    pub(super) fn locate(workspace: &Workspace, report: &mut ExecutionReport) -> Option<Self> {
        let root = match workspace.locate_root() {
            Ok(root) => root,
            Err(source) => {
                report
                    .lockfile_observation_errors
                    .push(LockfileObservationError::LocateWorkspace { source });
                return None;
            }
        };
        let config = match RegistryConfig::load(&workspace.directory) {
            Ok(config) => config,
            Err(source) => {
                report
                    .lockfile_observation_errors
                    .push(LockfileObservationError::Configuration { source });
                return None;
            }
        };
        let mut lockfile = Self {
            path: config.lockfile_path(&workspace.directory, &root),
            previous: None,
        };
        lockfile.observe(report);
        Some(lockfile)
    }

    fn observe(&mut self, report: &mut ExecutionReport) {
        let current = match std::fs::read(&self.path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(source) => {
                report
                    .lockfile_observation_errors
                    .push(LockfileObservationError::Read {
                        path: self.path.clone(),
                        source,
                    });
                return;
            }
        };
        if let Some(previous) = &self.previous
            && let Some(contents) = &current
            && previous.as_ref() != Some(contents)
            && !report
                .writes
                .iter()
                .any(|write| matches!(write.kind, WrittenPathKind::Lockfile(_)))
        {
            let change = if previous.is_none() {
                LockfileChange::Created
            } else {
                LockfileChange::Modified
            };
            report.writes.push(WrittenPath {
                path: self.path.clone(),
                kind: WrittenPathKind::Lockfile(change),
            });
        }
        self.previous = Some(current);
    }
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
