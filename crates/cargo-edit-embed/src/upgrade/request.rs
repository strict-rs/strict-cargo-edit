use std::ffi::OsString;
use std::path::PathBuf;

pub use cargo_edit::RustVersion;

/// Arguments for one Cargo Upgrade invocation.
///
/// Typed settings are parsed before the raw arguments. Repeated calls to setters follow the same
/// duplicate and conflict rules as the corresponding command-line options.
#[derive(Clone, Debug)]
pub struct UpgradeRequest {
    pub(super) directory: PathBuf,
    options: Vec<OsString>,
    arguments: Vec<OsString>,
}

impl UpgradeRequest {
    /// Use an explicit directory for workspace discovery and Cargo configuration.
    pub fn in_dir(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            options: Vec::new(),
            arguments: Vec::new(),
        }
    }

    /// Supply arguments following `cargo upgrade`, including a `--` separator when applicable.
    pub fn args(mut self, args: impl IntoIterator<Item = impl Into<OsString>>) -> Self {
        self.arguments.extend(args.into_iter().map(Into::into));
        self
    }

    /// Select a root or member manifest relative to the invocation directory.
    pub fn manifest_path(self, path: impl Into<PathBuf>) -> Self {
        self.option("--manifest-path", path.into().into_os_string())
    }

    /// Allow compatible upgrades when enabled.
    pub fn compatible(self, allow: bool) -> Self {
        self.status("--compatible", allow)
    }

    /// Allow incompatible upgrades when enabled.
    pub fn incompatible(self, allow: bool) -> Self {
        self.status("--incompatible", allow)
    }

    /// Allow changing pinned requirements when enabled.
    pub fn pinned(self, allow: bool) -> Self {
        self.status("--pinned", allow)
    }

    /// Select whether Cargo updates locked dependencies recursively.
    pub fn recursive(self, recursive: bool) -> Self {
        self.option("--recursive", if recursive { "true" } else { "false" })
    }

    /// Add package selectors with optional version requirements.
    pub fn packages(self, selectors: impl IntoIterator<Item = impl Into<OsString>>) -> Self {
        selectors.into_iter().fold(self, |request, selector| {
            request.option("--package", selector)
        })
    }

    /// Add dependency declaration keys to exclude.
    pub fn exclude(self, keys: impl IntoIterator<Item = impl Into<OsString>>) -> Self {
        keys.into_iter()
            .fold(self, |request, key| request.option("--exclude", key))
    }

    /// Override manifest Rust version bounds.
    pub fn rust_version(self, version: RustVersion) -> Self {
        self.option(
            "--rust-version",
            format!("{}.{}.{}", version.major, version.minor, version.patch),
        )
    }

    /// Ignore manifest Rust version bounds.
    pub fn ignore_rust_version(self) -> Self {
        self.flag("--ignore-rust-version")
    }

    /// Preview manifest changes without writing manifests or the workspace lockfile.
    pub fn dry_run(self) -> Self {
        self.flag("--dry-run")
    }

    /// Require the workspace manifests and lockfile to be current.
    pub fn locked(self) -> Self {
        self.flag("--locked")
    }

    pub(super) fn command_line(&self) -> impl Iterator<Item = OsString> + '_ {
        ["cargo", "upgrade"]
            .into_iter()
            .map(OsString::from)
            .chain(self.options.iter().cloned())
            .chain(self.arguments.iter().cloned())
    }

    fn status(self, flag: &str, allow: bool) -> Self {
        self.option(flag, if allow { "allow" } else { "ignore" })
    }

    fn option(mut self, flag: &str, value: impl Into<OsString>) -> Self {
        self.options.extend([flag.into(), value.into()]);
        self
    }

    fn flag(mut self, flag: &str) -> Self {
        self.options.push(flag.into());
        self
    }
}
