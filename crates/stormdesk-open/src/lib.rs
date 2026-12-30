//! SESS-010: a file or a URL opened with its default application. What is opened is only ever given to
//! an application that is installed; it is never run itself, and no shell sees it.

pub mod entries;

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read as _};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use stormdesk_model::desktop_entry::{DESKTOP_NAME, DesktopEntry};
use stormdesk_model::mime::{self, Associations, MimeTypes};

/// Why something was not opened.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}: there is no such file")]
    NoFile(String),
    #[error("{0}: it is not on this computer")]
    Elsewhere(String),
    #[error("{0}: its name cannot be given to an application")]
    Name(String),
    #[error("no application opens {0}")]
    NoApplication(String),
    #[error("{0} does not say how it opens this")]
    NoCommand(String),
    #[error("{0}: {1}")]
    Read(String, io::Error),
    #[error("{0} did not start: {1}")]
    Start(String, io::Error),
}

impl Error {
    /// The program's exit code for it.
    pub fn code(&self) -> u8 {
        match self {
            Self::NoFile(_) | Self::Elsewhere(_) | Self::Name(_) | Self::Read(..) => 2,
            Self::NoApplication(_) | Self::NoCommand(_) => 3,
            Self::Start(..) => 4,
        }
    }
}

/// Where the lists and the types are, the most important first.
#[derive(Debug, Clone, Default)]
pub struct Places {
    /// The `mimeapps.list` files that may be there.
    pub lists: Vec<PathBuf>,
    pub applications: Vec<PathBuf>,
    /// The shared MIME databases.
    pub types: Vec<PathBuf>,
    /// Where programs are.
    pub path: Vec<PathBuf>,
}

impl Places {
    /// Those the environment names.
    pub fn from_env() -> Self {
        let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
        let absolute = |v: &OsStr| -> Vec<PathBuf> {
            std::env::split_paths(v)
                .filter(|p| p.is_absolute())
                .collect()
        };
        let mut config = env("XDG_CONFIG_HOME").map_or_else(Vec::new, |v| absolute(&v));
        if config.is_empty() {
            config.extend(env("HOME").map(|h| PathBuf::from(h).join(".config")));
        }
        let shared = env("XDG_CONFIG_DIRS").unwrap_or_else(|| "/etc/xdg".into());
        config.extend(absolute(&shared));
        let applications = entries::dirs();
        let desktops = env("XDG_CURRENT_DESKTOP").unwrap_or_else(|| DESKTOP_NAME.into());
        let desktops = desktops.to_string_lossy().to_lowercase();
        let lists = config
            .iter()
            .chain(&applications)
            .flat_map(|dir| {
                let own = desktops.split(':').filter(|d| !d.contains('/'));
                own.map(|d| dir.join(format!("{d}-mimeapps.list")))
                    .chain([dir.join("mimeapps.list")])
                    .collect::<Vec<_>>()
            })
            .collect();
        Self {
            lists,
            types: applications
                .iter()
                .filter_map(|d| Some(d.parent()?.join("mime")))
                .collect(),
            applications,
            path: absolute(&env("PATH").unwrap_or_else(|| "/usr/local/bin:/usr/bin".into())),
        }
    }

    fn types(&self) -> MimeTypes {
        let mut types = MimeTypes::default();
        let read = |dir: &Path, name: &str| std::fs::read_to_string(dir.join(name));
        for dir in &self.types {
            types.insert_globs(&read(dir, "globs2").unwrap_or_default());
            types.insert_subclasses(&read(dir, "subclasses").unwrap_or_default());
            types.insert_aliases(&read(dir, "aliases").unwrap_or_default());
        }
        types
    }

    /// Whether `program` can be run.
    fn has(&self, program: &str) -> bool {
        let runs = |p: &Path| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        };
        if program.contains('/') {
            return runs(Path::new(program));
        }
        self.path.iter().any(|dir| runs(&dir.join(program)))
    }

    fn works(&self, entry: &DesktopEntry) -> bool {
        let program = entry.command_for(None).and_then(|c| c.into_iter().next());
        program.is_some_and(|p| self.has(&p))
            && entry.try_exec.as_deref().is_none_or(|p| self.has(p))
    }
}

/// What is to be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    url: String,
    /// On this machine.
    path: Option<PathBuf>,
}

/// A URL, or a file: one that is there is a file, whatever its name looks like.
fn target(text: &OsStr) -> Result<Target, Error> {
    let shown = text.to_string_lossy().into_owned();
    let path = Path::new(text);
    let path = if path.exists() {
        std::path::absolute(path).map_err(|e| Error::Read(shown.clone(), e))?
    } else {
        match text.to_str().and_then(mime::scheme).as_deref() {
            None => return Err(Error::NoFile(shown)),
            Some("file") => {
                let path = mime::path_of(&shown).ok_or_else(|| Error::Elsewhere(shown.clone()))?;
                PathBuf::from(std::ffi::OsString::from_vec(path))
            }
            Some(_) => {
                return Ok(Target {
                    url: shown,
                    path: None,
                });
            }
        }
    };
    if !path.exists() {
        return Err(Error::NoFile(shown));
    }
    Ok(Target {
        url: mime::url_of(path.as_os_str().as_bytes()),
        path: Some(path),
    })
}

/// The type of what is opened; that of a URL elsewhere is its scheme's.
fn type_of(target: &Target, types: &MimeTypes) -> Result<String, Error> {
    let Some(path) = &target.path else {
        let scheme = mime::scheme(&target.url).unwrap_or_default();
        return Ok(format!("x-scheme-handler/{scheme}"));
    };
    let failed = |e| Error::Read(path.display().to_string(), e);
    let meta = path.metadata().map_err(failed)?;
    if meta.is_dir() {
        return Ok(mime::DIRECTORY.into());
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if let Some(mime) = types.of_name(&name) {
        return Ok(mime.into());
    }
    if !meta.is_file() {
        // Reading a pipe could take what is for somebody else, or never end.
        return Ok(mime::UNKNOWN.into());
    }
    let mut start = Vec::new();
    let file = File::open(path).map_err(failed)?;
    file.take(4096).read_to_end(&mut start).map_err(failed)?;
    Ok(mime::of_content(&start).into())
}

/// The command that opens `text`.
pub fn command(places: &Places, text: &OsStr) -> Result<Vec<String>, Error> {
    let target = target(text)?;
    let types = places.types();
    let mime = type_of(&target, &types)?;
    let mut associations = Associations::default();
    for list in &places.lists {
        if let Ok(text) = std::fs::read_to_string(list) {
            associations.insert(&text);
        }
    }
    let apps = entries::load(&places.applications);
    let entry = associations
        .choose(&types.lineage(&mime), &apps, |e| places.works(e))
        .ok_or_else(|| Error::NoApplication(mime.clone()))?;
    let path = match &target.path {
        Some(p) => Some(
            p.to_str()
                .ok_or_else(|| Error::Name(p.display().to_string()))?,
        ),
        None => None,
    };
    entry
        .command_for(Some((&target.url, path)))
        .ok_or_else(|| Error::NoCommand(entry.name.clone()))
}

/// Open `text`. The application goes on by itself, with the activation token this process was given.
pub fn open(places: &Places, text: &OsStr) -> Result<(), Error> {
    let command = command(places, text)?;
    let Some((program, args)) = command.split_first() else {
        return Err(Error::NoCommand(text.to_string_lossy().into_owned()));
    };
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .process_group(0)
        .spawn()
        .map(drop)
        .map_err(|e| Error::Start(program.clone(), e))
}
