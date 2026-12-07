use std::ffi::OsString;
use std::path::PathBuf;

use clap::{Args, Parser};

use crate::RustVersion;

/// Upgrade dependency version requirements in Cargo.toml manifest files
#[derive(Debug, Args)]
#[command(version)]
pub struct UpgradeArgs {
    /// Print changes to be made without making them.
    #[arg(long, short = 'n')]
    pub(super) dry_run: bool,

    /// Path to the manifest to upgrade
    #[arg(long, value_name = "PATH")]
    pub(super) manifest_path: Option<PathBuf>,

    /// Override `rust-version`
    #[arg(long, value_name = "VER", conflicts_with = "ignore_rust_version")]
    pub(super) rust_version: Option<RustVersion>,

    /// Ignore `rust-version` specification in packages
    #[arg(long)]
    pub(super) ignore_rust_version: bool,

    /// Require `Cargo.toml` to be up to date
    #[arg(long)]
    pub(super) locked: bool,

    #[command(flatten)]
    verbose: clap_verbosity_flag::Verbosity,

    /// Unstable (nightly-only) flags
    #[arg(short = 'Z', value_name = "FLAG", global = true, value_enum)]
    unstable_features: Vec<UnstableOptions>,

    /// Upgrade to latest compatible version
    #[arg(
        long,
        num_args=0..=1,
        value_name = "allow|ignore",
        hide_possible_values = true,
        default_value = "allow",
        default_missing_value = "allow",
        help_heading = "Version",
        value_enum,
    )]
    pub(super) compatible: Status,

    /// Upgrade to latest incompatible version
    #[arg(
        short,
        long,
        num_args=0..=1,
        value_name = "allow|ignore",
        hide_possible_values = true,
        default_value = "ignore",
        default_missing_value = "allow",
        help_heading = "Version",
        value_enum,
    )]
    pub(super) incompatible: Status,

    /// Upgrade pinned to latest incompatible version
    #[arg(
        long,
        num_args=0..=1,
        value_name = "allow|ignore",
        hide_possible_values = true,
        default_value = "ignore",
        default_missing_value = "allow",
        help_heading = "Version",
        value_enum,
    )]
    pub(super) pinned: Status,

    /// Crate to be upgraded
    #[arg(
        long,
        short,
        value_name = "PKGID[@<VERSION>]",
        help_heading = "Dependencies"
    )]
    pub(super) package: Vec<String>,

    /// Exclude a dependency declaration by its Cargo.toml key.
    #[arg(long, value_name = "DEPENDENCY", help_heading = "Dependencies")]
    pub(super) exclude: Vec<String>,

    /// Recursively update locked dependencies
    #[arg(
        long,
        num_args=0..=1,
        action = clap::ArgAction::Set,
        value_name = "true|false",
        default_missing_value = "true",
        hide_possible_values = true,
        help_heading = "Dependencies"
    )]
    pub(super) recursive: Option<bool>,
}

impl UpgradeArgs {
    pub fn log_level_filter(&self) -> log::LevelFilter {
        self.verbose.log_level_filter()
    }

    pub fn verbose_num(&self) -> i8 {
        match self.verbose.filter() {
            clap_verbosity_flag::VerbosityFilter::Off => -1,
            clap_verbosity_flag::VerbosityFilter::Error => 0,
            clap_verbosity_flag::VerbosityFilter::Warn => 1,
            clap_verbosity_flag::VerbosityFilter::Info => 2,
            clap_verbosity_flag::VerbosityFilter::Debug => 3,
            clap_verbosity_flag::VerbosityFilter::Trace => 4,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(super) enum Status {
    #[value(alias = "true")]
    Allow,
    #[value(alias = "false")]
    Ignore,
}

impl Status {
    pub(super) fn as_bool(&self) -> bool {
        match self {
            Self::Allow => true,
            Self::Ignore => false,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, clap::ValueEnum)]
enum UnstableOptions {}
#[derive(Debug, Parser)]
#[command(bin_name = "cargo")]
#[command(styles = clap_cargo::style::CLAP_STYLING)]
enum Command {
    Upgrade(UpgradeArgs),
}

pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<UpgradeArgs, clap::Error> {
    let Command::Upgrade(args) = Command::try_parse_from(args)?;
    Ok(args)
}

#[test]
fn verify_app() {
    use clap::CommandFactory;
    Command::command().debug_assert();
}
