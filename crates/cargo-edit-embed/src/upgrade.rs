//! Run the same upgrade operation as `cargo upgrade`, with explicit invocation context.

mod request;
mod result;

use std::io::{self, Write};

use cargo_edit::upgrade::{self as driver, ChildOutput, Renderer};
use termcolor::{Ansi, ColorSpec, NoColor, WriteColor};

pub use cargo_edit::upgrade::{
    ArgumentError, ArgumentErrorKind, CargoUpdate, DecisionReason, DependencyDecision,
    Failure as ExecutionFailure, LocateFailure, LockfileChange, LockfileObservationError,
    ManifestDecisions, ManifestStage, MetadataError, MetadataStage, UpdateKind, UpgradeEvent,
    Warning, WrittenPath, WrittenPathKind,
};
pub use request::{RustVersion, UpgradeRequest};
pub use result::{InformationalOutput, UpgradeError, UpgradeFailure, UpgradeReport, UpgradeWrites};

/// Writers and terminal capabilities supplied by the caller.
pub struct UpgradeIo<'a> {
    pub stdout: &'a mut dyn Write,
    pub stderr: &'a mut dyn Write,
    pub stdout_is_terminal: bool,
    pub stderr_is_terminal: bool,
}

/// Observes synchronous events without taking ownership of their report data.
pub type UpgradeObserver<'a> = dyn FnMut(&UpgradeEvent<'_>) + 'a;

/// Run an upgrade without writing to the host's output streams.
///
/// Successful manifest writes remain on disk if Cargo cannot finish the operation. Serialize
/// writes to a given workspace, including its lockfile, while an upgrade is running.
///
/// ```no_run
/// use cargo_edit_embed::upgrade::{self, UpgradeRequest};
///
/// let request = UpgradeRequest::in_dir("workspace")
///     .manifest_path("Cargo.toml")
///     .recursive(true)
///     .incompatible(true)
///     .pinned(true)
///     .exclude(["legacy-dependency"]);
/// let report = upgrade::run(&request)?;
/// for path in report.writes().manifests() {
///     println!("{}", path.display());
/// }
/// # Ok::<(), upgrade::UpgradeError>(())
/// ```
pub fn run(request: &UpgradeRequest) -> Result<UpgradeReport, UpgradeError> {
    run_inner(request, None, None)
}

/// Run an upgrade with synchronous progress events.
pub fn run_with_observer(
    request: &UpgradeRequest,
    mut observer: impl FnMut(&UpgradeEvent<'_>),
) -> Result<UpgradeReport, UpgradeError> {
    run_inner(request, None, Some(&mut observer))
}

/// Run an upgrade and render command output to caller-owned writers.
///
/// Fatal diagnostics are returned as typed errors. Output failure returns the report for work
/// performed before the failure.
pub fn run_with_io(
    request: &UpgradeRequest,
    io: UpgradeIo<'_>,
    observer: Option<&mut UpgradeObserver<'_>>,
) -> Result<UpgradeReport, UpgradeError> {
    run_inner(request, Some(io), observer)
}

fn run_inner(
    request: &UpgradeRequest,
    io: Option<UpgradeIo<'_>>,
    mut observer: Option<&mut UpgradeObserver<'_>>,
) -> Result<UpgradeReport, UpgradeError> {
    let args = match driver::parse(request.command_line()) {
        Ok(args) => args,
        Err(error) => {
            let informational = match error.kind() {
                ArgumentErrorKind::DisplayHelp => InformationalOutput::Help(error.to_string()),
                ArgumentErrorKind::DisplayVersion => {
                    InformationalOutput::Version(error.to_string())
                }
                _ => {
                    return Err(UpgradeError::new(
                        UpgradeFailure::Arguments(error),
                        UpgradeReport::default(),
                    ));
                }
            };
            let report = UpgradeReport::from_information(informational);
            if let Some(io) = io {
                let styled = error.render();
                let text = if io.stdout_is_terminal {
                    styled.ansi().to_string()
                } else {
                    styled.to_string()
                };
                if let Err(source) = io
                    .stdout
                    .write_all(text.as_bytes())
                    .and_then(|()| io.stdout.flush())
                {
                    return Err(UpgradeError::output(source, report));
                }
            }
            return Ok(report);
        }
    };

    let mut renderer = io.map(|io| {
        Renderer::new(
            ColorWriter::new(io.stdout, io.stdout_is_terminal),
            ColorWriter::new(io.stderr, io.stderr_is_terminal),
            args.verbose_num(),
        )
    });
    let result = driver::execute(&args, &request.directory, ChildOutput::Capture, |event| {
        if let Some(observer) = &mut observer {
            observer(&event);
        }
        if let Some(renderer) = &mut renderer {
            renderer.render(&event)?;
        }
        Ok(())
    });
    let flush = renderer.as_mut().map(Renderer::flush).transpose();
    match result {
        Ok(report) => {
            let report = UpgradeReport::from_execution(Box::new(report));
            match flush {
                Ok(_) => Ok(report),
                Err(source) => Err(UpgradeError::output(source, report)),
            }
        }
        Err(error) => {
            let mut report = UpgradeReport::from_execution(error.report);
            report.output_flush_error = flush.err();
            Err(UpgradeError::new(
                UpgradeFailure::Execution(error.failure),
                report,
            ))
        }
    }
}

enum ColorWriter<'a> {
    Plain(NoColor<&'a mut dyn Write>),
    Color(Ansi<&'a mut dyn Write>),
}

impl<'a> ColorWriter<'a> {
    fn new(writer: &'a mut dyn Write, is_terminal: bool) -> Self {
        if is_terminal {
            Self::Color(Ansi::new(writer))
        } else {
            Self::Plain(NoColor::new(writer))
        }
    }

    fn inner(&mut self) -> &mut dyn WriteColor {
        match self {
            Self::Plain(writer) => writer,
            Self::Color(writer) => writer,
        }
    }
}

impl Write for ColorWriter<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.inner().write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner().flush()
    }
}

impl WriteColor for ColorWriter<'_> {
    fn supports_color(&self) -> bool {
        matches!(self, Self::Color(_))
    }

    fn set_color(&mut self, spec: &ColorSpec) -> io::Result<()> {
        self.inner().set_color(spec)
    }

    fn reset(&mut self) -> io::Result<()> {
        self.inner().reset()
    }
}
