//! `lux-engine studio`: the engine and the Studio web app on one port (07 §2.3).
//!
//! * **Studio build discovery** ([`discover_studio`]), first match wins:
//!   1. `--studio-dir <DIR>`: must hold `index.html`, else an error;
//!   2. the build embedded into the binary (`--features embed-studio`);
//!   3. a development checkout: `apps/studio/dist` below an ancestor of the executable
//!      (`target/debug/lux-engine` → the workspace) or of the current directory.
//! * **Project** ([`prepare_project`]): `--project P` opens `P`, or creates a new blank
//!   project there when `P` does not exist; without `--project` the default project
//!   `<data_dir>/projects/first-light` is used, seeded once from the `examples/first-light`
//!   project compiled into the binary (later runs reopen it with the user's edits).
//! * **URL**: printed on stdout; `--open` hands it to the desktop's browser launcher. When
//!   this platform cannot grant local browser sessions (01 §15.3, see
//!   [`lux_api::pairing`]), the URL carries a single-use pairing code in its fragment
//!   (`#pair=123456`, never sent to any server or written to an HTTP log).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};

use lux_api::studio::StudioSource;
use lux_persist::{MigrationRegistry, ProjectStore, StoreConfig};

use crate::engine::EngineError;

/// One file of a project compiled into the binary.
#[derive(Debug)]
pub struct SeedFile {
    /// Path relative to the project root (`/` separators).
    pub path: &'static str,
    /// Contents.
    pub bytes: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/first_light.rs"));

#[cfg(feature = "embed-studio")]
#[allow(unreachable_pub)]
mod embedded {
    include!(concat!(env!("OUT_DIR"), "/studio_embed.rs"));
}

/// The Studio build compiled into this binary, if it was built with `embed-studio`.
#[must_use]
pub fn embedded_studio() -> Option<StudioSource> {
    #[cfg(feature = "embed-studio")]
    {
        StudioSource::embedded(embedded::STUDIO_FILES).ok()
    }
    #[cfg(not(feature = "embed-studio"))]
    {
        None
    }
}

/// Where the served Studio came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StudioOrigin {
    /// `--studio-dir`.
    Explicit,
    /// Compiled into the binary.
    Embedded,
    /// Found in a development checkout.
    Checkout,
}

/// `apps/studio/dist` below `start` or one of its ancestors (at most 8 levels up).
fn checkout_dist(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .take(8)
        .map(|a| a.join("apps/studio/dist"))
        .find(|d| d.join(lux_api::studio::INDEX_HTML).is_file())
}

/// Finds the Studio web build (order in the module docs). `Ok(None)` when there is none.
///
/// # Errors
/// [`EngineError::Usage`] when `explicit` is not a built Studio.
pub fn discover_studio(
    explicit: Option<&Path>,
) -> Result<Option<(StudioSource, StudioOrigin)>, EngineError> {
    if let Some(dir) = explicit {
        return StudioSource::dir(dir)
            .map(|s| Some((s, StudioOrigin::Explicit)))
            .map_err(|e| EngineError::Usage(e.to_string()));
    }
    if let Some(s) = embedded_studio() {
        return Ok(Some((s, StudioOrigin::Embedded)));
    }
    let exe = std::env::current_exe().ok();
    let cwd = std::env::current_dir().ok();
    let found = exe
        .as_deref()
        .and_then(Path::parent)
        .and_then(checkout_dist)
        .or_else(|| cwd.as_deref().and_then(checkout_dist));
    Ok(found
        .and_then(|d| StudioSource::dir(d).ok())
        .map(|s| (s, StudioOrigin::Checkout)))
}

/// The hint printed when no Studio build exists.
pub const NO_STUDIO_HINT: &str = "no Studio web build found. Build it with \
`pnpm install && pnpm -C apps/studio build` (it is picked up from apps/studio/dist), pass \
--studio-dir <dist>, or use a binary built with `--features embed-studio`";

/// `<data_dir>/projects/first-light`.
#[must_use]
pub fn default_project_dir() -> PathBuf {
    lux_persist::dirs::data_dir()
        .join("projects")
        .join("first-light")
}

/// How [`prepare_project`] obtained the project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectOrigin {
    /// An existing project.
    Existing,
    /// The default project, seeded from the bundled example now.
    Seeded,
    /// A new blank project created now.
    Created,
}

fn seed(dir: &Path, files: &[SeedFile]) -> Result<(), EngineError> {
    for f in files {
        let target = f
            .path
            .split('/')
            .fold(dir.to_path_buf(), |p, seg| p.join(seg));
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| EngineError::io(format!("creating {}", parent.display()), e))?;
        }
        std::fs::write(&target, f.bytes)
            .map_err(|e| EngineError::io(format!("writing {}", target.display()), e))?;
    }
    Ok(())
}

fn is_empty_dir(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_none())
}

/// Resolves the project of `lux-engine studio` (rules in the module docs); `default_dir`
/// is [`default_project_dir`] outside tests.
///
/// # Errors
/// [`EngineError::Usage`] when the default directory exists but is not a project,
/// [`EngineError::Io`] / [`EngineError::Persist`] when seeding or creating fails.
pub fn prepare_project(
    arg: Option<&Path>,
    default_dir: &Path,
) -> Result<(PathBuf, ProjectOrigin), EngineError> {
    let Some(path) = arg else {
        if default_dir.join("project.json").is_file() {
            return Ok((default_dir.to_owned(), ProjectOrigin::Existing));
        }
        if default_dir.exists() && !is_empty_dir(default_dir) {
            return Err(EngineError::Usage(format!(
                "{} exists but is not a LuxGraph project; move it away or pass --project",
                default_dir.display()
            )));
        }
        seed(default_dir, FIRST_LIGHT_FILES)?;
        return Ok((default_dir.to_owned(), ProjectOrigin::Seeded));
    };
    if path.exists() {
        return Ok((path.to_owned(), ProjectOrigin::Existing));
    }
    let name = path.file_stem().map_or_else(
        || "Untitled".to_owned(),
        |s| s.to_string_lossy().into_owned(),
    );
    let store = ProjectStore::with_config(MigrationRegistry::builtin(), StoreConfig::default());
    // Dropping the loaded project releases its lock; the engine opens it again.
    drop(
        store
            .create(path, &name)
            .map_err(|e| EngineError::Usage(format!("creating {}: {e}", path.display())))?,
    );
    Ok((path.to_owned(), ProjectOrigin::Created))
}

/// The browser URL of a server bound to `addr` (`0.0.0.0` → `127.0.0.1`).
#[must_use]
pub fn studio_url(addr: SocketAddr) -> String {
    let ip = match addr.ip() {
        IpAddr::V4(v4) if v4.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(v6) if v6.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    format!("http://{}/", SocketAddr::new(ip, addr.port()))
}

/// Hands `url` to the desktop's browser launcher (no shell involved).
///
/// # Errors
/// The launcher could not be started.
pub fn open_browser(url: &str) -> std::io::Result<()> {
    let mut cmd = if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else if cfg!(windows) {
        let mut c = std::process::Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else {
        std::process::Command::new("xdg-open")
    };
    let mut child = cmd
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    // Reap the launcher when it exits (it returns at once; without a wait it would stay a
    // zombie for the engine's lifetime). If no thread can be started the browser still
    // opens; only that zombie remains.
    let _reaper = std::thread::Builder::new()
        .name("lux-open-browser".to_owned())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn bundled_example_is_complete() {
        assert!(FIRST_LIGHT_FILES.iter().any(|f| f.path == "project.json"));
        assert!(
            FIRST_LIGHT_FILES
                .iter()
                .any(|f| f.path == "stage/props.json")
        );
        assert!(FIRST_LIGHT_FILES.iter().all(|f| !f.path.starts_with('/')));
    }

    #[test]
    fn default_project_is_seeded_once_and_then_reopened() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("projects/first-light");
        let (p, o) = prepare_project(None, &dir).unwrap();
        assert_eq!((p.as_path(), o), (dir.as_path(), ProjectOrigin::Seeded));
        // The seeded project loads and compiles.
        let prepared = crate::engine::prepare(&crate::engine::EngineOptions::new(&dir)).unwrap();
        assert!(prepared.show().pixel_count() > 0);
        // User edits survive: the second run does not reseed.
        std::fs::write(dir.join("marker"), "x").unwrap();
        let (_, o) = prepare_project(None, &dir).unwrap();
        assert_eq!(o, ProjectOrigin::Existing);
        assert!(dir.join("marker").exists());

        let junk = tmp.path().join("junk");
        std::fs::create_dir_all(&junk).unwrap();
        std::fs::write(junk.join("x.txt"), "x").unwrap();
        assert!(matches!(
            prepare_project(None, &junk),
            Err(EngineError::Usage(_))
        ));
    }

    #[test]
    fn missing_project_paths_become_new_projects() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("My Show");
        let (got, o) = prepare_project(Some(&p), tmp.path()).unwrap();
        assert_eq!((got.as_path(), o), (p.as_path(), ProjectOrigin::Created));
        assert!(p.join("project.json").is_file());
        let (_, o) = prepare_project(Some(&p), tmp.path()).unwrap();
        assert_eq!(o, ProjectOrigin::Existing);
    }

    #[test]
    fn urls_and_discovery() {
        assert_eq!(
            studio_url("127.0.0.1:7700".parse().unwrap()),
            "http://127.0.0.1:7700/"
        );
        assert_eq!(
            studio_url("0.0.0.0:7700".parse().unwrap()),
            "http://127.0.0.1:7700/"
        );
        assert_eq!(studio_url("[::]:80".parse().unwrap()), "http://[::1]:80/");
        let tmp = tempfile::tempdir().unwrap();
        assert!(matches!(
            discover_studio(Some(tmp.path())),
            Err(EngineError::Usage(_))
        ));
        let dist = tmp.path().join("apps/studio/dist");
        std::fs::create_dir_all(&dist).unwrap();
        std::fs::write(dist.join("index.html"), "<html>").unwrap();
        let deep = tmp.path().join("target/debug/deps");
        std::fs::create_dir_all(&deep).unwrap();
        assert_eq!(
            checkout_dist(&deep).unwrap().canonicalize().unwrap(),
            dist.canonicalize().unwrap()
        );
        let (s, o) = discover_studio(Some(&dist)).unwrap().unwrap();
        assert_eq!(o, StudioOrigin::Explicit);
        assert!(matches!(s, StudioSource::Dir(_)));
    }

    #[test]
    fn embedded_build_matches_the_feature() {
        let embedded = embedded_studio();
        assert_eq!(embedded.is_some(), cfg!(feature = "embed-studio"));
        if let Some(StudioSource::Embedded(files)) = embedded {
            assert!(files.iter().any(|f| f.path == "index.html"));
            assert!(files.iter().all(|f| !f.path.ends_with(".map")));
            let (_, o) = discover_studio(None).unwrap().unwrap();
            assert_eq!(o, StudioOrigin::Embedded);
        }
    }
}
