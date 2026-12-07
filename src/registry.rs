use super::errors::{CargoResult, Context};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use url::Url;

const CRATES_IO_INDEX: &str = tame_index::index::sparse::CRATES_IO_HTTP_INDEX;
const CRATES_IO_REGISTRY: &str = "crates-io";

/// Find the URL of a registry
pub fn registry_url(manifest_path: &Path, registry: Option<&str>) -> CargoResult<Url> {
    // TODO support local registry sources, directory sources, git sources: https://doc.rust-lang.org/cargo/reference/source-replacement.html?highlight=replace-with#source-replacement
    let dir = manifest_path
        .parent()
        .context("missing manifest directory")?;
    RegistryConfig::load_with_home(dir, home::cargo_home()?)?.url(registry)
}

#[derive(Default)]
pub(crate) struct RegistryConfig {
    sources: HashMap<String, Source>,
    offline: Option<bool>,
    lockfile_path: Option<PathBuf>,
}

impl RegistryConfig {
    pub(crate) fn url(&self, registry: Option<&str>) -> CargoResult<Url> {
        let mut name = registry.unwrap_or(CRATES_IO_REGISTRY);
        let mut visited = HashSet::new();
        loop {
            if name == CRATES_IO_INDEX {
                name = CRATES_IO_REGISTRY;
            }
            anyhow::ensure!(
                visited.insert(name),
                "cycle in registry replacements at '{name}'"
            );
            let source = self.sources.get(name);
            if let Some(next) = source.and_then(|s| s.replace_with.as_deref()) {
                name = next;
                continue;
            }
            let url = source
                .and_then(|s| s.registry.as_deref())
                .or_else(|| (name == CRATES_IO_REGISTRY).then_some(CRATES_IO_INDEX))
                .with_context(|| format!("The registry '{name}' could not be found"))?;
            return Url::parse(url).context("invalid `registry` field");
        }
    }

    pub(crate) fn offline(&self) -> CargoResult<bool> {
        match std::env::var("CARGO_NET_OFFLINE") {
            Ok(value) => value
                .parse()
                .context("CARGO_NET_OFFLINE must be true or false"),
            Err(std::env::VarError::NotPresent) => Ok(self.offline.unwrap_or_default()),
            Err(error) => Err(error).context("invalid CARGO_NET_OFFLINE"),
        }
    }

    pub(crate) fn load(dir: &Path) -> CargoResult<Self> {
        Self::load_with_home(dir, home::cargo_home_with_cwd(dir)?)
    }

    fn load_with_home(dir: &Path, cargo_home: PathBuf) -> CargoResult<Self> {
        let mut config = Self::default();
        let dirs = dir
            .ancestors()
            .map(|p| p.join(".cargo"))
            .chain([cargo_home]);
        for dir in dirs {
            // Cargo prefers the extensionless file when both are present.
            let path = [dir.join("config"), dir.join("config.toml")]
                .into_iter()
                .find(|p| p.is_file());
            if let Some(path) = path {
                config.read_file(&path, &mut Vec::new())?;
            }
        }
        Ok(config)
    }

    #[cfg(feature = "upgrade-driver")]
    pub(crate) fn lockfile_path(&self, dir: &Path, workspace: &Path) -> PathBuf {
        std::env::var_os("CARGO_RESOLVER_LOCKFILE_PATH")
            .map(|path| dir.join(path))
            .or_else(|| self.lockfile_path.clone())
            .unwrap_or_else(|| workspace.join("Cargo.lock"))
    }

    fn read_file(&mut self, path: &Path, parents: &mut Vec<PathBuf>) -> CargoResult<()> {
        let canonical = std::fs::canonicalize(path)?;
        anyhow::ensure!(
            !parents.contains(&canonical),
            "cycle in Cargo config includes at {}",
            path.display()
        );
        parents.push(canonical);
        let contents = std::fs::read_to_string(path)?;
        let file: ConfigFile = toml::from_str(&contents)
            .with_context(|| format!("invalid cargo config at {}", path.display()))?;
        // Visit the highest precedence values first: this file, then its includes in reverse order.
        self.offline = self.offline.or(file.net.offline);
        if self.lockfile_path.is_none()
            && let Some(lockfile) = file.resolver.lockfile_path
        {
            // Cargo resolves file-defined paths two levels above the defining config file.
            let root = path.parent().and_then(Path::parent).unwrap_or(path);
            self.lockfile_path = Some(root.join(lockfile));
        }
        for (key, value) in file.registries {
            let merged = self.sources.entry(key).or_default();
            if merged.registry.is_none() {
                merged.registry = value.index;
            }
        }
        for (key, value) in file.source {
            let merged = self.sources.entry(key).or_default();
            if merged.registry.is_none() {
                merged.registry = value.registry;
            }
            if merged.replace_with.is_none() {
                merged.replace_with = value.replace_with;
            }
        }
        for include in file.include.into_iter().rev() {
            let (relative, optional) = match include {
                Include::Path(path) => (path, false),
                Include::Options { path, optional } => (path, optional),
            };
            let included = path.with_file_name(relative);
            anyhow::ensure!(
                included.extension().is_some_and(|e| e == "toml"),
                "expected a .toml Cargo config include: {}",
                included.display()
            );
            if !optional || included.try_exists()? {
                self.read_file(&included, parents).with_context(|| {
                    format!(
                        "failed to include {} from {}",
                        included.display(),
                        path.display()
                    )
                })?;
            }
        }
        parents.pop();
        Ok(())
    }
}

#[derive(Deserialize)]
struct ConfigFile {
    #[serde(default)]
    include: Vec<Include>,
    #[serde(default)]
    net: Net,
    #[serde(default)]
    resolver: Resolver,
    #[serde(default)]
    registries: HashMap<String, Registry>,
    #[serde(default)]
    source: HashMap<String, Source>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Include {
    Path(PathBuf),
    Options {
        path: PathBuf,
        #[serde(default)]
        optional: bool,
    },
}

#[derive(Default, Deserialize)]
struct Net {
    offline: Option<bool>,
}

#[derive(Default, Deserialize)]
struct Resolver {
    #[serde(rename = "lockfile-path")]
    lockfile_path: Option<PathBuf>,
}

#[derive(Default, Debug, Deserialize)]
struct Source {
    #[serde(rename = "replace-with")]
    replace_with: Option<String>,
    registry: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Registry {
    index: Option<String>,
}

mod code_from_cargo {
    #![allow(dead_code)]

    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub(super) enum Kind {
        Git(GitReference),
        Path,
        Registry,
        LocalRegistry,
        Directory,
    }

    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub(super) enum GitReference {
        Tag(String),
        Branch(String),
        Rev(String),
        DefaultBranch,
    }
}
