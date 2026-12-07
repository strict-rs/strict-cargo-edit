use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io;

use semver::VersionReq;
use termcolor::{Color, ColorSpec, StandardStream, WriteColor};

use crate::util::{colorize_stderr, colorize_stdout, write_status};

use super::{DecisionReason as Reason, DependencyDecision, UpdateKind, UpgradeEvent, Warning};

pub struct Renderer<S, E> {
    stdout: S,
    stderr: E,
    verbosity: i8,
    uninteresting: BTreeMap<&'static str, BTreeSet<String>>,
}

impl Renderer<StandardStream, StandardStream> {
    pub fn terminal(verbosity: i8) -> Self {
        Self::new(
            StandardStream::stdout(colorize_stdout()),
            StandardStream::stderr(colorize_stderr()),
            verbosity,
        )
    }
}

impl<S: WriteColor, E: WriteColor> Renderer<S, E> {
    pub fn new(stdout: S, stderr: E, verbosity: i8) -> Self {
        Self {
            stdout,
            stderr,
            verbosity,
            uninteresting: BTreeMap::new(),
        }
    }

    pub fn render(&mut self, event: &UpgradeEvent<'_>) -> io::Result<()> {
        match event {
            UpgradeEvent::Checking { package, .. } => {
                self.status("Checking", &format!("{package}'s dependencies"))
            }
            UpgradeEvent::Warning(Warning::UnsupportedEntry {
                declaration_key,
                source,
                ..
            }) => self.warn(&format!(
                "ignoring {declaration_key}, unsupported entry: {source}"
            )),
            UpgradeEvent::Warning(Warning::UnsupportedSource {
                declaration_key,
                source,
                ..
            }) if self.verbosity > 0 => {
                let source = source
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "unknown".to_owned());
                self.warn(&format!("ignoring {declaration_key}, source is {source}"))
            }
            UpgradeEvent::Decisions(manifest) => {
                let mut interesting = Vec::new();
                for row in manifest.dependencies.iter().map(Dep::from) {
                    if row.show_for(self.verbosity) {
                        interesting.push(row);
                    } else {
                        self.uninteresting
                            .entry(row.long_reason())
                            .or_default()
                            .insert(row.name);
                    }
                }
                print_upgrade(&mut self.stdout, interesting)
            }
            UpgradeEvent::Updating {
                kind: UpdateKind::Git,
                ..
            } => self.status("Upgrading", "git dependencies"),
            UpgradeEvent::Updating {
                kind: UpdateKind::Recursive,
                ..
            } => self.status("Upgrading", "recursive dependencies"),
            UpgradeEvent::Updated(update) => {
                if let Some(output) = &update.output
                    && !matches!(update.kind, UpdateKind::Precise { .. })
                {
                    self.stdout.write_all(&output.stdout)?;
                    self.stderr.write_all(&output.stderr)?;
                }
                Ok(())
            }
            UpgradeEvent::Hints {
                pinned,
                incompatible,
                dry_run,
            } => {
                if *pinned {
                    self.note("Re-run with `--pinned` to upgrade pinned version requirements")?;
                }
                if *incompatible {
                    self.note(
                        "Re-run with `--incompatible` to upgrade incompatible version requirements",
                    )?;
                }
                if !self.uninteresting.is_empty() {
                    let flags = if self.verbosity > 0 {
                        "`--verbose --verbose`"
                    } else {
                        "`--verbose`"
                    };
                    let mut note = format!("Re-run with {flags} to show more dependencies");
                    for (reason, deps) in &self.uninteresting {
                        // Formatting into a String is infallible.
                        write!(&mut note, "\n  {reason}: ").expect("formatting hint");
                        if deps.len() <= 3 {
                            note.push_str(
                                &deps
                                    .iter()
                                    .map(String::as_str)
                                    .collect::<Vec<_>>()
                                    .join(", "),
                            );
                        } else {
                            write!(&mut note, "{} packages", deps.len()).expect("formatting hint");
                        }
                    }
                    self.note(&note)?;
                }
                if *dry_run {
                    self.warn("aborting upgrade due to dry run")?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub fn flush(&mut self) -> io::Result<()> {
        let stdout = self.stdout.flush();
        stdout.and(self.stderr.flush())
    }

    fn status(&mut self, title: &str, message: &str) -> io::Result<()> {
        write_status(&mut self.stderr, title, message, Color::Green, true)
    }

    fn note(&mut self, message: &str) -> io::Result<()> {
        write_status(&mut self.stderr, "note", message, Color::Cyan, false)
    }

    fn warn(&mut self, message: &str) -> io::Result<()> {
        write_status(&mut self.stderr, "warning", message, Color::Yellow, false)
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Dep {
    name: String,
    old_version_req: Option<String>,
    compatible_version: Option<String>,
    latest_version: Option<String>,
    new_version_req: Option<String>,
    reason: Option<Reason>,
}

impl From<&DependencyDecision> for Dep {
    fn from(decision: &DependencyDecision) -> Self {
        let name = if decision.renamed {
            format!("{} ({})", decision.package, decision.declaration_key)
        } else {
            decision.package.clone()
        };
        Self {
            name,
            old_version_req: decision.old_version_req.clone(),
            compatible_version: decision.compatible_version.clone(),
            latest_version: decision.latest_version.clone(),
            new_version_req: decision.new_version_req.clone(),
            reason: decision.reason,
        }
    }
}

impl Dep {
    fn old_version_req(&self) -> &str {
        self.old_version_req.as_deref().unwrap_or("-")
    }

    fn old_version_req_spec(&self) -> ColorSpec {
        ColorSpec::new()
    }

    fn compatible_version(&self) -> &str {
        self.compatible_version.as_deref().unwrap_or("-")
    }

    fn compatible_version_spec(&self) -> ColorSpec {
        let mut spec = ColorSpec::new();
        if !self.is_compatible_latest() {
            spec.set_fg(Some(Color::Yellow));
        }
        spec
    }

    fn is_compatible_latest(&self) -> bool {
        if self.compatible_version.is_none() || self.latest_version.is_none() {
            true
        } else {
            self.compatible_version == self.latest_version
        }
    }

    fn latest_version(&self) -> &str {
        self.latest_version.as_deref().unwrap_or("-")
    }

    fn new_version_req(&self) -> &str {
        self.new_version_req.as_deref().unwrap_or("-")
    }

    fn new_version_req_spec(&self) -> ColorSpec {
        let mut spec = ColorSpec::new();
        if self.req_changed() {
            spec.set_fg(Some(Color::Green));
        }
        if self.reason.unwrap_or(Reason::Latest).is_upgradeable() {
            spec.set_fg(Some(Color::Yellow));
        }
        if let Some(latest_version) = self
            .latest_version
            .as_ref()
            .and_then(|v| semver::Version::parse(v).ok())
            && let Some(new_version_req) = &self.new_version_req
            && let Ok(new_version_req) = VersionReq::parse(new_version_req)
            && !new_version_req.matches(&latest_version)
        {
            spec.set_fg(Some(Color::Red));
        }
        spec
    }

    fn req_changed(&self) -> bool {
        self.new_version_req != self.old_version_req
    }

    fn short_reason(&self) -> &'static str {
        self.reason.map(|r| r.as_short()).unwrap_or("")
    }

    fn long_reason(&self) -> &'static str {
        self.reason.map(|r| r.as_long()).unwrap_or("")
    }

    fn reason_spec(&self) -> ColorSpec {
        let mut spec = ColorSpec::new();
        if self.reason.unwrap_or(Reason::Latest).is_warning() {
            spec.set_fg(Some(Color::Yellow));
        }
        spec
    }

    fn show_for(&self, verbosity: i8) -> bool {
        if 2 <= verbosity {
            return true;
        }

        if self.req_changed() {
            return true;
        }
        if 0 < verbosity {
            if self.reason.unwrap_or(Reason::Latest).is_upgradeable() {
                return true;
            }

            if !self.old_req_matches_latest() {
                // Show excluded cases with potential
                return true;
            }
        }

        false
    }

    fn old_req_matches_latest(&self) -> bool {
        if let Some(latest_version) = self
            .latest_version
            .as_ref()
            .and_then(|v| semver::Version::parse(v).ok())
            && let Some(old_version_req) = &self.old_version_req
            && let Ok(old_version_req) = VersionReq::parse(old_version_req)
        {
            return old_version_req.matches(&latest_version);
        }
        true
    }
}

impl Reason {
    fn is_upgradeable(&self) -> bool {
        match self {
            Self::Latest => false,
            Self::Compatible => true,
            Self::Incompatible => true,
            Self::Pinned => true,
            Self::GitSource => false,
            Self::PathSource => false,
            Self::Excluded => false,
        }
    }

    fn is_warning(&self) -> bool {
        match self {
            Self::Latest => false,
            Self::Compatible => false,
            Self::Incompatible => true,
            Self::Pinned => true,
            Self::GitSource => false,
            Self::PathSource => false,
            Self::Excluded => false,
        }
    }

    fn as_short(&self) -> &'static str {
        match self {
            Self::Latest => "",
            Self::Compatible => "compatible",
            Self::Incompatible => "incompatible",
            Self::Pinned => "pinned",
            Self::GitSource => "git",
            Self::PathSource => "local",
            Self::Excluded => "excluded",
        }
    }

    fn as_long(&self) -> &'static str {
        match self {
            Self::Latest => "latest",
            Self::Compatible => "compatible",
            Self::Incompatible => "incompatible",
            Self::Pinned => "pinned",
            Self::GitSource => "git",
            Self::PathSource => "local",
            Self::Excluded => "excluded",
        }
    }
}

/// Print a message if the new dependency version is different from the old one.
fn print_upgrade(output: &mut impl WriteColor, mut interesting: Vec<Dep>) -> io::Result<()> {
    if interesting.is_empty() {
        return Ok(());
    }
    interesting.splice(
        0..0,
        [
            Dep {
                name: "name".to_owned(),
                old_version_req: Some("old req".to_owned()),
                compatible_version: Some("compatible".to_owned()),
                latest_version: Some("latest".to_owned()),
                new_version_req: Some("new req".to_owned()),
                reason: None,
            },
            Dep {
                name: "====".to_owned(),
                old_version_req: Some("=======".to_owned()),
                compatible_version: Some("==========".to_owned()),
                latest_version: Some("======".to_owned()),
                new_version_req: Some("=======".to_owned()),
                reason: None,
            },
        ],
    );
    let mut width = [0; 6];
    for (i, dep) in interesting.iter().enumerate() {
        width[0] = width[0].max(dep.name.len());
        width[1] = width[1].max(dep.old_version_req().len());
        width[2] = width[2].max(dep.compatible_version().len());
        width[3] = width[3].max(dep.latest_version().len());
        width[4] = width[4].max(dep.new_version_req().len());
        if 1 < i {
            width[5] = width[5].max(dep.short_reason().len());
        }
    }
    if 0 < width[5] {
        width[5] = width[5].max("note".len());
    }

    for (i, dep) in interesting.iter().enumerate() {
        let is_header = (0..=1).contains(&i);
        let mut header_spec = ColorSpec::new();
        header_spec.set_bold(true);

        let spec = if is_header {
            header_spec.clone()
        } else {
            ColorSpec::new()
        };
        write_cell(output, &dep.name, width[0], &spec)?;

        output.write_all(b" ")?;
        let spec = if is_header {
            header_spec.clone()
        } else {
            dep.old_version_req_spec()
        };
        write_cell(output, dep.old_version_req(), width[1], &spec)?;

        output.write_all(b" ")?;
        let spec = if is_header {
            header_spec.clone()
        } else {
            dep.compatible_version_spec()
        };
        write_cell(output, dep.compatible_version(), width[2], &spec)?;

        output.write_all(b" ")?;
        let spec = if is_header {
            header_spec.clone()
        } else {
            ColorSpec::new()
        };
        write_cell(output, dep.latest_version(), width[3], &spec)?;

        output.write_all(b" ")?;
        let spec = if is_header {
            header_spec.clone()
        } else {
            dep.new_version_req_spec()
        };
        write_cell(output, dep.new_version_req(), width[4], &spec)?;

        if 0 < width[5] {
            output.write_all(b" ")?;
            let spec = if is_header {
                header_spec.clone()
            } else {
                dep.reason_spec()
            };
            let reason = match i {
                0 => "note",
                1 => "====",
                _ => dep.short_reason(),
            };
            write_cell(output, reason, width[5], &spec)?;
        }

        output.write_all(b"\n")?;
    }

    Ok(())
}

fn write_cell(
    output: &mut impl WriteColor,
    content: &str,
    width: usize,
    spec: &ColorSpec,
) -> io::Result<()> {
    output.set_color(spec)?;
    output.write_all(content.as_bytes())?;
    output.reset()?;
    for _ in 0..(width - content.len()) {
        output.write_all(b" ")?;
    }
    Ok(())
}
