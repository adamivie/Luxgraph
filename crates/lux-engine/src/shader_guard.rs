//! Device-loss suspects of WGSL shader nodes (M1c-B1 §7.2).
//!
//! A user shader can hang or crash the GPU (TDR, device loss) despite the IR loop guards
//! (§7.1): a driver bug, an enormous loop budget the user asked for. The guard remembers which
//! shaders were running when the device went away, so the next build leaves them out (black,
//! `W0704`) instead of losing the device again, until the user re-enables them with
//! `shader.enable`.
//!
//! States per shader **semantic hash** (directive edits do not change it, 02 §10.3):
//!
//! * **armed** — introduced by an epoch and not yet proven; written (and fsynced) *before*
//!   that epoch is installed, so a crash or hang that kills the process leaves the record;
//! * **trusted** — ran [`TRUST_AFTER`] on a live GPU epoch without a loss;
//! * **suspect** — armed when the device was lost, or armed at startup (the previous process
//!   died with it armed). Suspects are published to [`lux_graph::shader::set_suspect`]: their
//!   builds return black with `W0704`, and the suspect generation is part of the per-graph
//!   compile cache key, so suspect and enabled builds never alias.
//!
//! `shader.enable` moves a suspect back to armed (it must prove itself again).
//!
//! Persistence: `shader_guard.json` in the watchdog state dir (next to the boot journal), or
//! in memory only when no path is configured (tests, offline renders). Control thread only;
//! nothing here runs on Render.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Time a GPU epoch must run without a device loss before its armed shaders are trusted.
pub const TRUST_AFTER: Duration = Duration::from_secs(2);

/// File name of the persisted guard in the state dir.
pub const FILE_NAME: &str = "shader_guard.json";

/// The persisted sets (lowercase hex semantic hashes).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardState {
    /// Introduced and not yet proven.
    #[serde(default)]
    pub armed: BTreeSet<String>,
    /// Ran without a loss.
    #[serde(default)]
    pub trusted: BTreeSet<String>,
    /// Running when the device was lost (built black until enabled).
    #[serde(default)]
    pub suspect: BTreeSet<String>,
}

/// The shader guard of one engine process.
#[derive(Debug)]
pub struct ShaderGuard {
    path: Option<PathBuf>,
    state: GuardState,
    /// When the shaders armed last became live on a GPU epoch.
    armed_since: Option<Instant>,
}

/// Lowercase hex of a semantic hash.
#[must_use]
pub fn hex(hash: &[u8; 32]) -> String {
    lux_graph::shader::hex(hash)
}

fn unhex(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(out)
}

impl ShaderGuard {
    /// An in-memory guard (nothing persisted).
    #[must_use]
    pub fn in_memory() -> Self {
        Self {
            path: None,
            state: GuardState::default(),
            armed_since: None,
        }
    }

    /// Opens the guard persisted at `path` (missing or unreadable: empty). Records still armed
    /// from the previous process become suspect (it died with them running) and every suspect
    /// is published to the shader compiler.
    #[must_use]
    pub fn open(path: Option<&Path>) -> Self {
        let mut g = Self::in_memory();
        g.path = path.map(Path::to_path_buf);
        if let Some(p) = path {
            match std::fs::read(p) {
                Ok(bytes) => match serde_json::from_slice::<GuardState>(&bytes) {
                    Ok(s) => g.state = s,
                    Err(e) => tracing::warn!(path = %p.display(), "shader guard unreadable: {e}"),
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => tracing::warn!(path = %p.display(), "shader guard unreadable: {e}"),
            }
        }
        if !g.state.armed.is_empty() {
            tracing::warn!(
                count = g.state.armed.len(),
                "shaders were armed when the previous engine process ended; marking them suspect"
            );
            let armed = std::mem::take(&mut g.state.armed);
            g.state.suspect.extend(armed);
            g.persist();
        }
        for h in &g.state.suspect {
            if let Some(h) = unhex(h) {
                lux_graph::shader::set_suspect(h, true);
            }
        }
        g
    }

    /// The current sets.
    #[must_use]
    pub fn state(&self) -> &GuardState {
        &self.state
    }

    /// Arms the shaders of an epoch about to be installed on the GPU (those neither trusted
    /// nor suspect), persisting (fsync) before returning. Returns the number newly armed.
    pub fn arm(&mut self, hashes: impl IntoIterator<Item = [u8; 32]>, now: Instant) -> usize {
        let mut added = 0;
        for h in hashes {
            let h = hex(&h);
            if self.state.trusted.contains(&h) || self.state.suspect.contains(&h) {
                continue;
            }
            if self.state.armed.insert(h) {
                added += 1;
            }
        }
        if added > 0 {
            self.armed_since = Some(now);
            self.persist();
        }
        added
    }

    /// Control tick on a live GPU epoch: armed shaders that ran [`TRUST_AFTER`] become trusted.
    pub fn tick(&mut self, gpu_live: bool, now: Instant) {
        if !gpu_live {
            self.armed_since = None;
            return;
        }
        if self.state.armed.is_empty() {
            return;
        }
        let since = *self.armed_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= TRUST_AFTER {
            let armed = std::mem::take(&mut self.state.armed);
            self.state.trusted.extend(armed);
            self.armed_since = None;
            self.persist();
        }
    }

    /// The GPU device was lost: every armed shader becomes suspect (published; persisted).
    /// Returns the number of new suspects.
    pub fn on_device_lost(&mut self) -> usize {
        let armed = std::mem::take(&mut self.state.armed);
        let n = armed.len();
        for h in &armed {
            if let Some(b) = unhex(h) {
                lux_graph::shader::set_suspect(b, true);
            }
        }
        self.state.suspect.extend(armed);
        self.armed_since = None;
        if n > 0 {
            tracing::warn!(
                count = n,
                "GPU lost with shaders armed; marking them suspect (W0704)"
            );
            self.persist();
        }
        n
    }

    /// `shader.enable`: a suspect goes back to armed (it is built again and must prove itself).
    /// Returns `true` if it was suspect.
    pub fn enable(&mut self, hash: &[u8; 32]) -> bool {
        let h = hex(hash);
        let was = self.state.suspect.remove(&h);
        lux_graph::shader::set_suspect(*hash, false);
        if was {
            self.persist();
        }
        was
    }

    /// Writes the state (atomic replace; the file is fsynced before the rename).
    fn persist(&self) {
        let Some(path) = &self.path else {
            return;
        };
        if let Err(e) = write_synced(path, &self.state) {
            tracing::error!(path = %path.display(), "shader guard not persisted: {e}");
        }
    }
}

fn write_synced(path: &Path, state: &GuardState) -> std::io::Result<()> {
    use std::io::Write as _;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(state).map_err(std::io::Error::other)?)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

/// Semantic hashes of every shader instance a compiled show runs on the GPU (kernel call
/// sites and Image shader passes).
#[must_use]
pub fn gpu_shader_hashes(show: &crate::show::CompiledShow) -> BTreeSet<[u8; 32]> {
    let mut out = BTreeSet::new();
    if show.backend != lux_graph::caps::BackendKind::Gpu {
        return out;
    }
    for g in show.graphs.iter() {
        for k in g.kernels.iter() {
            for site in &k.shader_calls {
                out.insert(site.template.semantic_hash);
            }
        }
        for s in &g.shaders {
            out.insert(s.template.semantic_hash);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn h(b: u8) -> [u8; 32] {
        [b; 32]
    }

    #[test]
    fn arm_trust_suspect_enable_and_restart() {
        let dir = std::env::temp_dir().join(format!("lux-shader-guard-{}", std::process::id()));
        let path = dir.join(FILE_NAME);
        let _ = std::fs::remove_file(&path);
        let t0 = Instant::now();
        let mut g = ShaderGuard::open(Some(&path));
        assert_eq!(g.arm([h(0xA1), h(0xA2)], t0), 2);
        // Persisted before the epoch is installed.
        let on_disk: GuardState = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(on_disk.armed.len(), 2);
        // Trusted after TRUST_AFTER of live GPU frames.
        g.tick(true, t0 + Duration::from_millis(500));
        assert_eq!(g.state().armed.len(), 2);
        g.tick(true, t0 + TRUST_AFTER);
        assert_eq!(g.state().trusted.len(), 2);
        assert!(g.state().armed.is_empty());
        // Trusted shaders are not re-armed; a new one is, and a loss makes it suspect.
        assert_eq!(g.arm([h(0xA1), h(0xB1)], t0), 1);
        assert_eq!(g.on_device_lost(), 1);
        assert!(lux_graph::shader::is_suspect(&h(0xB1)));
        assert!(!lux_graph::shader::is_suspect(&h(0xA1)));
        // shader.enable re-arms it (no longer suspect).
        let gen0 = lux_graph::shader::suspect_generation();
        assert!(g.enable(&h(0xB1)));
        assert!(!lux_graph::shader::is_suspect(&h(0xB1)));
        assert_ne!(lux_graph::shader::suspect_generation(), gen0);
        // A process that dies with a shader armed: the next one starts with it suspect.
        assert_eq!(g.arm([h(0xC1)], t0), 1);
        drop(g);
        let g2 = ShaderGuard::open(Some(&path));
        assert!(g2.state().suspect.contains(&hex(&h(0xC1))));
        assert!(g2.state().armed.is_empty());
        assert!(lux_graph::shader::is_suspect(&h(0xC1)));
        lux_graph::shader::set_suspect(h(0xC1), false);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
