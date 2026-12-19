//! Where the hub gets products from, and where it puts them (#18).
//!
//! A product install needs four things: a **source** (the Worker, or a local
//! folder of `hub-publish` output), the **default Library**, the machine's
//! **`state\`** folder, and the **trust values** a release is checked
//! against (the embedded root and this user's checkpoint, ADR 0005).
//!
//! - **Release builds** have none of the source and trust values yet: the
//!   real keys are #17, the Windows trust store #54 and the Worker address
//!   #19. Until then the UI says downloads aren't set up, and nothing can be
//!   installed from an unsigned or self-signed source.
//! - **Debug builds** read a development config, a JSON file named by
//!   `--dev-config <file>` or `BUILDMED_HUB_DEV_CONFIG`. It names the source
//!   and the trust values, and may move the Library and `state\` to a test
//!   folder, so a developer can install with throwaway keys and no admin.
//!   Release builds ignore both.

use std::path::{Path, PathBuf};

use hub_engine::install::fs::{Fs, FsError, OsFs};
use hub_engine::trust::Embedded;
use serde::Deserialize;

/// Where products come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceConfig {
    /// A local folder of `hub-publish` output (development).
    Folder(PathBuf),
    /// The download Worker's origin, reached with the tester key.
    Worker(String),
}

/// Everything an install needs.
#[derive(Debug, Clone)]
pub struct Setup {
    pub source: SourceConfig,
    /// The default Library, `%ProgramFiles%\BuildMed\Library`.
    pub library: PathBuf,
    /// `%ProgramData%\BuildMed\Hub\state`.
    pub state: PathBuf,
    pub embedded: Embedded,
    /// The folder holding this user's trust checkpoint (and a machine anchor,
    /// if any). Development only until #54's Windows store.
    pub trust: PathBuf,
}

/// The hub's configuration: a setup, or why products can't be installed.
#[derive(Debug, Clone)]
pub struct Config {
    pub setup: Result<Setup, String>,
}

/// Why installs are off in a build without a source and trust values.
pub const NOT_SET_UP: &str = "Product downloads aren't set up in this build of BuildMed Hub yet.";

impl Config {
    /// The configuration for this run: the development config in a debug
    /// build when one is named, otherwise the release defaults.
    pub fn load() -> Self {
        #[cfg(debug_assertions)]
        if let Some(path) = dev_config_path(std::env::args(), std::env::var_os(DEV_ENV)) {
            return match DevConfig::read(&path).and_then(DevConfig::into_setup) {
                Ok(setup) => Config { setup: Ok(setup) },
                Err(e) => Config {
                    setup: Err(format!(
                        "The development config {} can't be used: {e}",
                        path.display()
                    )),
                },
            };
        }
        Config {
            setup: Err(NOT_SET_UP.to_owned()),
        }
    }
}

pub const DEV_ENV: &str = "BUILDMED_HUB_DEV_CONFIG";
const DEV_FLAG: &str = "--dev-config";

/// The development config's path: `--dev-config <file>` (or
/// `--dev-config=<file>`) first, then the environment variable.
pub fn dev_config_path(
    args: impl Iterator<Item = String>,
    env: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let mut args = args.skip(1);
    while let Some(arg) = args.next() {
        if arg == DEV_FLAG {
            return args.next().map(PathBuf::from);
        }
        if let Some(path) = arg.strip_prefix("--dev-config=") {
            return Some(PathBuf::from(path));
        }
    }
    env.filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The development config file.
///
/// ```json
/// {
///   "source": { "folder": "E:/hub-scratch/18/publish" },
///   "embedded": "E:/hub-scratch/18/embedded.json",
///   "trust": "E:/hub-scratch/18/trust",
///   "library": "E:/hub-scratch/18/Library",
///   "state": "E:/hub-scratch/18/state"
/// }
/// ```
///
/// `source` is `{ "folder": … }` or `{ "worker": "https://…" }`. `library`
/// and `state` default to the real machine folders. The trust folder, and a
/// test `state\` folder with its `index\` and `locks\`, are created if
/// missing; the real `state\` is setup's to make.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DevConfig {
    source: DevSource,
    embedded: PathBuf,
    trust: PathBuf,
    library: Option<PathBuf>,
    state: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
enum DevSource {
    Folder(PathBuf),
    Worker(String),
}

impl DevConfig {
    pub fn read(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())
    }

    pub fn into_setup(self) -> Result<Setup, String> {
        let embedded_bytes = std::fs::read(&self.embedded)
            .map_err(|e| format!("{}: {e}", self.embedded.display()))?;
        let embedded = Embedded::parse(&embedded_bytes)
            .map_err(|e| format!("{}: {e}", self.embedded.display()))?;
        // The paths are used as given, never resolved: the engine walks them
        // from the volume root and refuses links, and the folders made here
        // are made the same way (ADR 0004).
        let made = |path: &Path| {
            if !path.is_absolute() {
                return Err(format!("{} isn't a full path", path.display()));
            }
            create_folders(path).map_err(|e| format!("{}: {e}", path.display()))
        };
        let library = match self.library {
            Some(path) => {
                made(&path)?;
                path
            }
            None => default_library().ok_or("no default Library on this OS")?,
        };
        let state = match self.state {
            Some(path) => {
                for dir in ["index", "locks"] {
                    made(&path.join(dir))?;
                }
                path
            }
            None => default_state().ok_or("no machine state folder on this OS")?,
        };
        made(&self.trust)?;
        let source = match self.source {
            DevSource::Folder(path) => SourceConfig::Folder(path),
            DevSource::Worker(origin) => SourceConfig::Worker(origin),
        };
        Ok(Setup {
            source,
            library,
            state,
            embedded,
            trust: self.trust,
        })
    }
}

/// Creates the missing folders of `path` one at a time, each relative to its
/// parent's handle, from the nearest existing folder opened from the volume
/// root through the engine's `Fs` seam. A link anywhere on the way is
/// refused (`FsError::Unsafe`), never written through.
pub fn create_folders(path: &Path) -> Result<(), FsError> {
    let existing = path
        .ancestors()
        .find(|p| p.is_dir())
        .ok_or(FsError::NotFound)?;
    let missing: Vec<String> = path
        .strip_prefix(existing)
        .map_err(|_| FsError::NotFound)?
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let fs = OsFs;
    let mut dir = fs.open_path(existing)?;
    for name in missing {
        dir = match fs.create_dir(&dir, &name) {
            Ok(created) => created,
            Err(FsError::Exists) => fs.open_dir(&dir, &name)?,
            Err(e) => return Err(e),
        };
    }
    Ok(())
}

/// The path with links resolved, in its plain `C:\…` form on Windows (not
/// the `\\?\` form `canonicalize` gives). Tests only: the temp folder sits
/// behind a link on macOS, and the engine refuses links.
#[cfg(test)]
pub fn plain(path: &Path) -> PathBuf {
    let Ok(resolved) = std::fs::canonicalize(path) else {
        return path.to_owned();
    };
    #[cfg(windows)]
    {
        let text = resolved.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\")
            && !rest.starts_with("UNC\\")
        {
            return PathBuf::from(rest);
        }
    }
    resolved
}

/// `%ProgramFiles%\BuildMed\Library` (ADR 0004).
pub fn default_library() -> Option<PathBuf> {
    known::program_files().map(|p| p.join("BuildMed").join("Library"))
}

/// `%ProgramData%\BuildMed\Hub\state` (ADR 0004).
pub fn default_state() -> Option<PathBuf> {
    known::program_data().map(|p| p.join("BuildMed").join("Hub").join("state"))
}

#[cfg(windows)]
mod known {
    //! Known folders from `SHGetKnownFolderPath`, never the environment (ADR 0004).

    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;

    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{
        FOLDERID_ProgramData, FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
    };
    use windows_sys::core::GUID;

    fn known(id: &GUID) -> Option<PathBuf> {
        let mut raw = std::ptr::null_mut();
        // SAFETY: `id` is a valid folder ID; on return `raw` is a
        // NUL-terminated wide string that must be freed with CoTaskMemFree,
        // even on failure.
        let path = unsafe {
            let hr =
                SHGetKnownFolderPath(id, KF_FLAG_DEFAULT as u32, std::ptr::null_mut(), &mut raw);
            let path = (hr == 0 && !raw.is_null()).then(|| {
                let len = (0..).take_while(|&i| *raw.add(i) != 0).count();
                OsString::from_wide(std::slice::from_raw_parts(raw, len))
            });
            CoTaskMemFree(raw.cast());
            path
        };
        path.map(PathBuf::from)
    }

    pub fn program_files() -> Option<PathBuf> {
        known(&FOLDERID_ProgramFiles)
    }

    pub fn program_data() -> Option<PathBuf> {
        known(&FOLDERID_ProgramData)
    }
}

#[cfg(not(windows))]
mod known {
    //! Development on other OSes has no machine folders: name them in the
    //! development config.

    use std::path::PathBuf;

    pub fn program_files() -> Option<PathBuf> {
        None
    }

    pub fn program_data() -> Option<PathBuf> {
        None
    }
}

/// The temp folder for tests that put a Library or `state\` in it: on
/// Windows, if `TEMP` isn't on NTFS (the engine refuses other file systems;
/// a developer may point it at a ReFS Dev Drive), `%LOCALAPPDATA%\Temp`.
#[cfg(test)]
pub(crate) fn test_temp_dir() -> PathBuf {
    let temp = std::env::temp_dir();
    #[cfg(windows)]
    {
        let canonical = std::fs::canonicalize(&temp).unwrap_or_else(|_| temp.clone());
        if let Err(FsError::Unsupported(_)) = OsFs.open_path(&canonical) {
            let local = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA is set");
            return PathBuf::from(local).join("Temp");
        }
    }
    temp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> impl Iterator<Item = String> {
        std::iter::once("hub".to_owned()).chain(list.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn the_flag_wins_over_the_environment() {
        let env = Some("env.json".into());
        assert_eq!(
            dev_config_path(args(&["--dev-config", "a.json"]), env.clone()),
            Some("a.json".into())
        );
        assert_eq!(
            dev_config_path(args(&["--dev-config=b.json"]), env.clone()),
            Some("b.json".into())
        );
        assert_eq!(dev_config_path(args(&[]), env), Some("env.json".into()));
        assert_eq!(dev_config_path(args(&[]), Some("".into())), None);
        assert_eq!(dev_config_path(args(&["--dev-config"]), None), None);
    }

    #[test]
    fn a_dev_config_refuses_unknown_fields() {
        let dir = std::env::temp_dir().join(format!("hub-config-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dev.json");
        std::fs::write(
            &path,
            br#"{"source":{"folder":"x"},"embedded":"e","trust":"t","colour":"red"}"#,
        )
        .unwrap();
        assert!(DevConfig::read(&path).unwrap_err().contains("colour"));
        std::fs::write(
            &path,
            br#"{"source":{"ftp":"x"},"embedded":"e","trust":"t"}"#,
        )
        .unwrap();
        assert!(DevConfig::read(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn the_default_folders_come_from_known_folders() {
        let library = default_library().unwrap();
        assert!(library.ends_with(r"BuildMed\Library"), "{library:?}");
        assert!(library.is_absolute());
        let state = default_state().unwrap();
        assert!(state.ends_with(r"BuildMed\Hub\state"), "{state:?}");
    }
}

#[cfg(all(test, windows))]
mod link_tests {
    use super::*;

    #[test]
    fn a_dev_library_behind_a_junction_is_refused_and_nothing_is_written() {
        let root =
            plain(&test_temp_dir()).join(format!("hub-config-junction-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let target = root.join("real");
        std::fs::create_dir_all(&target).unwrap();
        let link = root.join("link");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        assert!(matches!(
            create_folders(&link.join("Library")),
            Err(FsError::Unsafe)
        ));
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
        create_folders(&root.join("plain").join("Library")).unwrap();
        assert!(root.join("plain").join("Library").is_dir());
        std::fs::remove_dir(&link).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }
}
