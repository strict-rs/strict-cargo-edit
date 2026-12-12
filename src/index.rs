use std::path::{Path, PathBuf};
use std::process::Command;

use tame_index::flock::{FileLock, LockOptions};
use tame_index::krate::IndexKrate;

use url::Url;

use super::errors::{CargoResult, Context};
use super::registry::RegistryConfig;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertsSource {
    /// Use certs from Mozilla's root certificate store.
    #[default]
    Webpki,
    /// Use certs from the system root certificate store.
    Native,
}

pub struct IndexCache {
    certs_source: CertsSource,
    config: Option<RegistryConfig>,
    index: std::collections::HashMap<Url, AnyIndexCache>,
    directory: Option<PathBuf>,
    // One Cargo invocation refreshes every authenticated registry in the selected workspace.
    authenticated_refresh: Option<Command>,
}

impl IndexCache {
    #[inline]
    pub fn new(certs_source: CertsSource) -> Self {
        Self {
            certs_source,
            config: None,
            index: Default::default(),
            directory: None,
            authenticated_refresh: None,
        }
    }

    #[cfg(feature = "upgrade-driver")]
    pub(crate) fn in_dir(certs_source: CertsSource, directory: &Path, refresh: Command) -> Self {
        Self {
            directory: Some(directory.to_owned()),
            authenticated_refresh: Some(refresh),
            ..Self::new(certs_source)
        }
    }

    /// Determines if the specified crate exists in the crates.io index
    #[inline]
    pub fn has_krate(&mut self, registry: &Url, name: &str) -> CargoResult<bool> {
        self.index(registry)
            .with_context(|| format!("failed to look up {name}"))?
            .has_krate(name)
    }

    /// Determines if the specified crate version exists in the crates.io index
    #[inline]
    pub fn has_krate_version(
        &mut self,
        registry: &Url,
        name: &str,
        version: &str,
    ) -> CargoResult<Option<bool>> {
        self.index(registry)
            .with_context(|| format!("failed to look up {name}@{version}"))?
            .has_krate_version(name, version)
    }

    #[inline]
    pub fn update_krate(&mut self, registry: &Url, name: &str) -> CargoResult<()> {
        self.index(registry)
            .with_context(|| format!("failed to look up {name}"))?
            .update_krate(name);
        Ok(())
    }

    pub fn krate(&mut self, registry: &Url, name: &str) -> CargoResult<Option<IndexKrate>> {
        self.index(registry)
            .with_context(|| format!("failed to look up {name}"))?
            .krate(name)
    }

    /// Looks up a manifest's named registry using Cargo's invocation directory and network policy.
    pub fn registry_krate(
        &mut self,
        registry: Option<&str>,
        name: &str,
    ) -> CargoResult<Option<IndexKrate>> {
        let url = self.config()?.url(registry)?;
        self.krate(&url, name)
    }

    fn config(&mut self) -> CargoResult<&RegistryConfig> {
        match &mut self.config {
            Some(config) => Ok(config),
            slot @ None => {
                let directory = match &self.directory {
                    Some(directory) => directory.clone(),
                    None => std::env::current_dir()?,
                };
                Ok(slot.insert(RegistryConfig::load(&directory)?))
            }
        }
    }

    fn index<'s>(&'s mut self, registry: &Url) -> CargoResult<&'s mut AnyIndexCache> {
        if !self.index.contains_key(registry) {
            let offline = registry.scheme() != "file" && self.config()?.offline()?;
            let index = AnyIndex::open(
                registry,
                self.certs_source,
                offline,
                self.directory.as_deref(),
                &mut self.authenticated_refresh,
            )?;
            let index = AnyIndexCache::new(index);
            self.index.insert(registry.clone(), index);
        }
        Ok(self.index.get_mut(registry).unwrap())
    }
}

struct AnyIndexCache {
    index: AnyIndex,
    cache: std::collections::HashMap<String, Option<IndexKrate>>,
}

impl AnyIndexCache {
    #[inline]
    fn new(index: AnyIndex) -> Self {
        Self {
            index,
            cache: std::collections::HashMap::new(),
        }
    }

    /// Determines if the specified crate exists in the crates.io index
    #[inline]
    fn has_krate(&mut self, name: &str) -> CargoResult<bool> {
        Ok(self.krate(name)?.map(|_| true).unwrap_or(false))
    }

    /// Determines if the specified crate version exists in the crates.io index
    #[inline]
    fn has_krate_version(&mut self, name: &str, version: &str) -> CargoResult<Option<bool>> {
        let krate = self.krate(name)?;
        Ok(krate.map(|ik| ik.versions.iter().any(|iv| iv.version == version)))
    }

    #[inline]
    fn update_krate(&mut self, name: &str) {
        self.cache.remove(name);
    }

    fn krate(&mut self, name: &str) -> CargoResult<Option<IndexKrate>> {
        if let Some(entry) = self.cache.get(name) {
            return Ok(entry.clone());
        }

        let entry = self.index.krate(name)?;
        self.cache.insert(name.to_owned(), entry.clone());
        Ok(entry)
    }
}

enum AnyIndex {
    Local(LocalIndex),
    Cached {
        index: tame_index::SparseIndex,
        cargo_home: Option<tame_index::PathBuf>,
        offline: bool,
    },
    Remote(RemoteIndex),
}

impl AnyIndex {
    fn open(
        url: &Url,
        certs_source: CertsSource,
        offline: bool,
        directory: Option<&Path>,
        authenticated_refresh: &mut Option<Command>,
    ) -> CargoResult<Self> {
        if url.scheme() == "file" {
            LocalIndex::open(url)
                .map(Self::Local)
                .with_context(|| format!("invalid local registry {url:?}"))
        } else {
            let location = tame_index::IndexUrl::NonCratesIo(url.as_str().into());
            let mut location = tame_index::IndexLocation::new(location);
            let cargo_home = if let Some(dir) = directory {
                let cargo_home = home::cargo_home_with_cwd(dir)?;
                let cargo_home = tame_index::PathBuf::from_path_buf(cargo_home)
                    .map_err(|path| anyhow::format_err!("invalid Cargo cache path {path:?}"))?;
                let dir = tame_index::Path::from_path(dir)
                    .context("Cargo invocation directory is not UTF-8")?;
                location.cargo_version = Some(tame_index::utils::cargo_version(Some(dir))?);
                Some(cargo_home)
            } else {
                None
            };
            let index = tame_index::SparseIndex::new(location.with_root(cargo_home.clone()))
                .with_context(|| format!("invalid registry {url:?}"))?;
            // Discovery has already loaded the registry configuration through Cargo. Never
            // copy a credential into an HTTP client or send a token to a redirected URL.
            let authenticated = directory.is_some()
                && index
                    .index_config()
                    .is_ok_and(|config| config.auth_required);
            if !offline && !authenticated {
                return Ok(Self::Remote(RemoteIndex::new(index, certs_source)));
            }
            if !offline && let Some(command) = authenticated_refresh.as_mut() {
                let output = command
                    .output()
                    .context("could not refresh the authenticated Cargo index")?;
                anyhow::ensure!(
                    output.status.success(),
                    "Cargo could not refresh the authenticated index ({}): {}",
                    output.status,
                    String::from_utf8_lossy(&output.stderr).trim()
                );
                *authenticated_refresh = None;
            }
            Ok(Self::Cached {
                index,
                cargo_home,
                offline,
            })
        }
    }

    fn krate(&mut self, name: &str) -> CargoResult<Option<IndexKrate>> {
        match self {
            Self::Local(index) => index.krate(name),
            Self::Cached {
                index,
                cargo_home,
                offline,
            } => {
                let mode = if *offline {
                    "while offline"
                } else {
                    "after Cargo's authenticated refresh"
                };
                let lock = LockOptions::cargo_package_lock(cargo_home.clone())?
                    .shared()
                    .lock(|_| None)
                    .with_context(|| {
                        format!("could not read the index cache for `{name}` {mode}")
                    })?;
                let entry = index
                    .cached_krate(name.try_into()?, &lock)?
                    .with_context(|| {
                        format!(
                            "no cached index entry for `{name}` in {} {mode}",
                            index.url()
                        )
                    })?;
                Ok(Some(entry.deserialize()?))
            }
            Self::Remote(index) => index.krate(name),
        }
    }
}

struct LocalIndex {
    index: tame_index::index::LocalIndex,
}

impl LocalIndex {
    fn open(url: &Url) -> CargoResult<Self> {
        let path = url
            .to_file_path()
            .map_err(|_err| anyhow::format_err!("invalid file path {url:?}"))?;
        let path = tame_index::PathBuf::from_path_buf(path)
            .map_err(|_err| anyhow::format_err!("invalid file path {url:?}"))?;
        Ok(Self {
            index: tame_index::index::LocalIndex::open(path)?,
        })
    }

    fn krate(&mut self, name: &str) -> CargoResult<Option<IndexKrate>> {
        let l = FileLock::unlocked();
        let Some(entry) = self.index.krate(name.try_into()?, &l)? else {
            return Ok(None);
        };

        Ok(entry.deserialize().map(Some)?)
    }
}

struct RemoteIndex {
    index: tame_index::SparseIndex,
    client: ureq::Agent,
    lock: FileLock,
    etag_cache: tame_index::EtagCache,
}

impl RemoteIndex {
    fn new(index: tame_index::SparseIndex, certs_source: CertsSource) -> Self {
        log::trace!("opening index entry for {}", index.url());
        let client = ureq::Agent::config_builder()
            // tame_index handles HTTP status codes internally
            .http_status_as_error(false)
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .provider(ureq::tls::TlsProvider::Rustls)
                    .root_certs(match certs_source {
                        CertsSource::Webpki => ureq::tls::RootCerts::WebPki,
                        CertsSource::Native => ureq::tls::RootCerts::PlatformVerifier,
                    })
                    .build(),
            )
            .build()
            .new_agent();

        let lock = FileLock::unlocked();

        Self {
            index,
            client,
            lock,
            etag_cache: Default::default(),
        }
    }

    fn krate(&mut self, name: &str) -> CargoResult<Option<IndexKrate>> {
        log::trace!("krate {name}");
        let krate_name = name.try_into()?;
        let req = self
            .etag_cache
            .make_remote_request(&self.index, krate_name, &self.lock)?;

        let (parts, mut body) = self.client.run(req.into())?.into_parts();
        let body = body.read_to_vec().context("failed to read response body")?;

        self.etag_cache
            .parse_remote_response(
                &self.index,
                krate_name,
                &ureq::http::Response::from_parts(parts, body),
                false,
                &self.lock,
            )
            .and_then(|ie| {
                if let Some(ie) = ie {
                    ie.deserialize().map(Some)
                } else {
                    Ok(None)
                }
            })
            .map_err(Into::into)
    }
}
