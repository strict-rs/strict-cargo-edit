use std::error::Error;
use std::fmt;
use std::io;
use std::path::Path;

use cargo_edit::upgrade::ExecutionReport;

use super::{
    ArgumentError, CargoUpdate, ExecutionFailure, LockfileObservationError, ManifestDecisions,
    MetadataError, Warning, WrittenPath, WrittenPathKind,
};

/// Informational output requested from the shared argument parser.
#[derive(Debug)]
#[non_exhaustive]
pub enum InformationalOutput {
    Help(String),
    Version(String),
}

/// Observed upgrade work and completed effects.
#[derive(Debug, Default)]
pub struct UpgradeReport {
    informational: Option<InformationalOutput>,
    execution: Box<ExecutionReport>,
    pub(super) output_flush_error: Option<io::Error>,
}

impl UpgradeReport {
    pub(super) fn from_information(informational: InformationalOutput) -> Self {
        Self {
            informational: Some(informational),
            ..Self::default()
        }
    }

    pub(super) fn from_execution(execution: Box<ExecutionReport>) -> Self {
        Self {
            execution,
            informational: None,
            output_flush_error: None,
        }
    }

    /// Informational output, when the request selected help or version.
    pub fn informational(&self) -> Option<&InformationalOutput> {
        self.informational.as_ref()
    }

    /// Views of the confirmed manifest and lockfile effects.
    pub fn writes(&self) -> UpgradeWrites<'_> {
        UpgradeWrites(&self.execution.writes)
    }

    /// Dependency decisions, grouped by their manifest.
    pub fn decisions(&self) -> &[ManifestDecisions] {
        &self.execution.decisions
    }

    /// Nonfatal diagnostics recorded during the operation.
    pub fn warnings(&self) -> &[Warning] {
        &self.execution.warnings
    }

    /// Completed successful targeted Cargo updates.
    pub fn updates(&self) -> &[CargoUpdate] {
        &self.execution.updates
    }

    /// Failed full resolution followed by successful workspace-only discovery.
    pub fn initial_resolution_failure(&self) -> Option<&MetadataError> {
        self.execution.initial_resolution_failure.as_ref()
    }

    /// Errors that prevented an observation of the effective lockfile.
    pub fn lockfile_observation_errors(&self) -> &[LockfileObservationError] {
        &self.execution.lockfile_observation_errors
    }

    /// Output error encountered while replaying a failing Cargo update.
    pub fn update_output_error(&self) -> Option<&io::Error> {
        self.execution.update_output_error.as_ref()
    }

    /// Flush error encountered after another failure.
    pub fn output_flush_error(&self) -> Option<&io::Error> {
        self.output_flush_error.as_ref()
    }
}

/// Combined and individual views of the same file effects.
#[derive(Clone, Copy, Debug)]
pub struct UpgradeWrites<'a>(&'a [WrittenPath]);

impl<'a> UpgradeWrites<'a> {
    /// Each confirmed path once, in order of first observed effect.
    pub fn all(self) -> &'a [WrittenPath] {
        self.0
    }

    /// Paths of successfully written manifests.
    pub fn manifests(self) -> impl Iterator<Item = &'a Path> {
        self.0.iter().filter_map(|write| {
            (write.kind == WrittenPathKind::Manifest).then_some(write.path.as_path())
        })
    }

    /// The effective lockfile, if Cargo created it or changed its contents.
    pub fn lockfile(self) -> Option<&'a WrittenPath> {
        self.0
            .iter()
            .find(|write| matches!(write.kind, WrittenPathKind::Lockfile(_)))
    }
}

/// Reason an upgrade could not complete.
#[derive(Debug)]
#[non_exhaustive]
pub enum UpgradeFailure {
    Arguments(ArgumentError),
    Execution(ExecutionFailure),
}

/// A failed upgrade carrying any effects and diagnostic evidence observed before failure.
#[derive(Debug)]
pub struct UpgradeError {
    failure: Box<UpgradeFailure>,
    report: UpgradeReport,
}

impl UpgradeError {
    pub(super) fn new(failure: UpgradeFailure, report: UpgradeReport) -> Self {
        Self {
            failure: Box::new(failure),
            report,
        }
    }

    pub(super) fn output(source: io::Error, report: UpgradeReport) -> Self {
        Self::new(
            UpgradeFailure::Execution(ExecutionFailure::Output { source }),
            report,
        )
    }

    /// Typed failure, including the underlying Cargo or I/O error where applicable.
    pub fn failure(&self) -> &UpgradeFailure {
        &self.failure
    }

    /// Work observed up to the point where execution stopped.
    pub fn report(&self) -> &UpgradeReport {
        &self.report
    }

    /// Take ownership of both the failure and the report.
    pub fn into_parts(self) -> (UpgradeFailure, UpgradeReport) {
        (*self.failure, self.report)
    }
}

impl fmt::Display for UpgradeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.failure.as_ref() {
            UpgradeFailure::Arguments(error) => error.fmt(f),
            UpgradeFailure::Execution(error) => error.fmt(f),
        }
    }
}

impl Error for UpgradeError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self.failure.as_ref() {
            UpgradeFailure::Arguments(error) => Some(error),
            UpgradeFailure::Execution(error) => Some(error),
        }
    }
}
