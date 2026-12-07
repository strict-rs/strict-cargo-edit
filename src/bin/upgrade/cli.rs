use std::path::Path;

use cargo_edit::upgrade::{
    ChildOutput, ExecutionError, Failure, MetadataStage, Renderer, UpdateKind, WrittenPathKind,
};
use cargo_edit::{CargoResult, upgrade};

pub(crate) fn exec() -> CargoResult<()> {
    let args = upgrade::parse(std::env::args_os()).unwrap_or_else(|error| error.exit());
    env_logger::Builder::from_env("CARGO_LOG")
        .filter_level(args.log_level_filter())
        .init();

    let directory = std::env::current_dir()?;
    let mut renderer = Renderer::terminal(args.verbose_num());
    upgrade::execute(&args, &directory, ChildOutput::Inherit, |event| {
        renderer.render(&event)
    })
    .map_err(|error| render_error(error, &directory))?;
    renderer.flush()?;
    Ok(())
}

fn render_error(error: ExecutionError, directory: &Path) -> anyhow::Error {
    let ExecutionError { failure, report } = error;
    let mut error = match failure {
        Failure::Directory { source, .. } | Failure::Output { source, .. } => source.into(),
        Failure::PackageSelector { source, .. }
        | Failure::Manifest { source, .. }
        | Failure::Registry { source, .. } => source,
        Failure::Metadata { stage, source, .. } => {
            let error = anyhow::Error::from(source);
            match stage {
                MetadataStage::EditedResolution => {
                    error.context("failed to resolve the edited workspace")
                }
                MetadataStage::UpdatedLockfile => {
                    error.context("failed to resolve the updated lockfile")
                }
                _ => error,
            }
        }
        Failure::WorkspaceDiscovery {
            resolution,
            discovery,
            ..
        } => with_metadata_failure(
            resolution.into(),
            "workspace-only discovery with `--no-deps`",
            discovery,
        ),
        Failure::UpdateExecution { kind, source, .. } => {
            let context = if matches!(kind, UpdateKind::Precise { .. }) {
                "failed to lock to precise version"
            } else {
                "failed to run cargo update"
            };
            anyhow::Error::from(source).context(context)
        }
        Failure::UpdateExit { update, .. } => {
            if let UpdateKind::Precise { version, .. } = &update.kind
                && let Some(output) = &update.output
            {
                anyhow::anyhow!(
                    "failed to lock to {version} ({}): {}",
                    update.status,
                    String::from_utf8_lossy(&output.stderr)
                )
            } else {
                anyhow::anyhow!("cargo update failed ({})", update.status)
            }
        }
        failure => failure.into(),
    };
    if let Some(initial) = report.initial_resolution_failure {
        error = with_metadata_failure(error, "initial workspace resolution", initial);
    }
    let paths: Vec<_> = report
        .writes
        .iter()
        .filter(|write| write.kind == WrittenPathKind::Manifest)
        .map(|write| {
            let path = &write.path;
            pathdiff::diff_paths(path, directory)
                .as_deref()
                .unwrap_or(path)
                .display()
                .to_string()
        })
        .collect();
    if !paths.is_empty() {
        error = error.context(format!("upgrade failed after writing {}", paths.join(", ")));
    }
    error
}

fn with_metadata_failure(
    primary: anyhow::Error,
    operation: &str,
    additional: cargo_metadata::Error,
) -> anyhow::Error {
    let same_diagnostic = matches!((primary.downcast_ref(), &additional),
        (Some(cargo_metadata::Error::CargoMetadata { stderr: first }), cargo_metadata::Error::CargoMetadata { stderr: second }) if first == second);
    if same_diagnostic {
        primary.context(format!(
            "{operation} also failed with the same Cargo diagnostic"
        ))
    } else {
        primary.context(format!("{operation} also failed: {additional}"))
    }
}
