use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Output};

#[derive(Debug, Default)]
#[non_exhaustive]
pub struct ExecutionReport {
    pub writes: Vec<WrittenPath>,
    pub decisions: Vec<ManifestDecisions>,
    pub warnings: Vec<Warning>,
    pub updates: Vec<CargoUpdate>,
    pub update_output_error: Option<io::Error>,
    pub initial_resolution_failure: Option<cargo_metadata::Error>,
    pub lockfile_observation_errors: Vec<LockfileObservationError>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenPath {
    pub path: PathBuf,
    pub kind: WrittenPathKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrittenPathKind {
    Manifest,
    Lockfile(LockfileChange),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockfileChange {
    Created,
    Modified,
}

#[derive(Debug)]
#[non_exhaustive]
pub enum LockfileObservationError {
    LocateWorkspace { source: LocateFailure },
    Configuration { source: anyhow::Error },
    Read { path: PathBuf, source: io::Error },
}

#[derive(Debug)]
#[non_exhaustive]
pub enum LocateFailure {
    Execute(io::Error),
    Exit(Output),
    InvalidOutput { output: Output },
}

#[derive(Debug)]
#[non_exhaustive]
pub struct ManifestDecisions {
    pub manifest: PathBuf,
    pub dependencies: Vec<DependencyDecision>,
}

#[derive(Debug)]
#[non_exhaustive]
pub struct DependencyDecision {
    pub declaration_key: String,
    pub package: String,
    pub renamed: bool,
    pub old_version_req: Option<String>,
    pub compatible_version: Option<String>,
    pub latest_version: Option<String>,
    pub new_version_req: Option<String>,
    pub reason: Option<DecisionReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum DecisionReason {
    Latest,
    Compatible,
    Incompatible,
    Pinned,
    GitSource,
    PathSource,
    Excluded,
}

#[derive(Debug)]
#[non_exhaustive]
pub enum Warning {
    UnsupportedEntry {
        manifest: PathBuf,
        declaration_key: String,
        source: anyhow::Error,
    },
    UnsupportedSource {
        manifest: PathBuf,
        declaration_key: String,
        source: Option<crate::Source>,
    },
}

#[derive(Debug)]
#[non_exhaustive]
pub enum UpgradeEvent<'a> {
    Resolving(MetadataStage),
    Checking {
        manifest: &'a Path,
        package: &'a str,
    },
    Warning(&'a Warning),
    Decisions(&'a ManifestDecisions),
    Updating {
        kind: &'a UpdateKind,
        packages: &'a [cargo_metadata::PackageId],
    },
    Updated(&'a CargoUpdate),
    Hints {
        pinned: bool,
        incompatible: bool,
        dry_run: bool,
    },
}

pub(super) fn emit(
    observer: &mut impl FnMut(UpgradeEvent<'_>) -> io::Result<()>,
    event: UpgradeEvent<'_>,
) -> Result<(), Failure> {
    observer(event).map_err(|source| Failure::Output { source })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MetadataStage {
    InitialResolution,
    WorkspaceDiscovery,
    EditedResolution,
    UpdatedLockfile,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum UpdateKind {
    Precise { version: String },
    Git,
    Recursive,
}

#[derive(Debug)]
#[non_exhaustive]
pub struct CargoUpdate {
    pub kind: UpdateKind,
    pub packages: Vec<cargo_metadata::PackageId>,
    pub status: ExitStatus,
    /// Streams are present when the process ran with captured output.
    pub output: Option<Output>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ManifestStage {
    Read,
    Edit,
    Write,
}

#[derive(Debug)]
#[non_exhaustive]
pub enum Failure {
    Directory {
        source: io::Error,
    },
    PackageSelector {
        selector: String,
        source: anyhow::Error,
    },
    MissingSelectors {
        packages: Vec<String>,
    },
    Manifest {
        path: PathBuf,
        stage: ManifestStage,
        source: anyhow::Error,
    },
    Registry {
        manifest: PathBuf,
        declaration_key: String,
        package: String,
        source: anyhow::Error,
    },
    Locked,
    Metadata {
        stage: MetadataStage,
        source: cargo_metadata::Error,
    },
    WorkspaceDiscovery {
        resolution: cargo_metadata::Error,
        discovery: cargo_metadata::Error,
    },
    UpdateExecution {
        kind: UpdateKind,
        packages: Vec<cargo_metadata::PackageId>,
        source: io::Error,
    },
    UpdateExit {
        update: CargoUpdate,
    },
    Output {
        source: io::Error,
    },
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Directory { .. } => f.write_str("cannot resolve the Cargo invocation directory"),
            Self::PackageSelector { selector, .. } => {
                write!(f, "invalid package selector {selector}")
            }
            Self::MissingSelectors { packages } if packages.len() == 1 => {
                write!(f, "dependency {} doesn't exist", packages.join(", "))
            }
            Self::MissingSelectors { packages } => {
                write!(f, "dependencies {} don't exist", packages.join(", "))
            }
            Self::Manifest { path, stage, .. } => {
                write!(f, "manifest {stage:?} failed for {}", path.display())
            }
            Self::Registry {
                package, source, ..
            } => write!(f, "registry lookup failed for {package}: {source:#}"),
            Self::Locked => f.write_str("cannot upgrade due to `--locked`"),
            Self::Metadata {
                stage: MetadataStage::EditedResolution,
                ..
            } => f.write_str("failed to resolve the edited workspace"),
            Self::Metadata {
                stage: MetadataStage::UpdatedLockfile,
                ..
            } => f.write_str("failed to resolve the updated lockfile"),
            Self::Metadata { .. } => f.write_str("failed to resolve the workspace"),
            Self::WorkspaceDiscovery { .. } => f.write_str("failed to discover the workspace"),
            Self::UpdateExecution { kind, .. } => {
                write!(f, "could not execute cargo update ({kind:?})")
            }
            Self::UpdateExit { update } => write!(
                f,
                "cargo update ({:?}) failed ({})",
                update.kind, update.status
            ),
            Self::Output { .. } => f.write_str("failed to write upgrade output"),
        }
    }
}

impl std::error::Error for Failure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Directory { source }
            | Self::UpdateExecution { source, .. }
            | Self::Output { source } => Some(source),
            Self::PackageSelector { source, .. }
            | Self::Manifest { source, .. }
            | Self::Registry { source, .. } => Some(source.as_ref()),
            Self::Metadata { source, .. } => Some(source),
            Self::WorkspaceDiscovery { resolution, .. } => Some(resolution),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct ExecutionError {
    pub failure: Failure,
    pub report: Box<ExecutionReport>,
}
