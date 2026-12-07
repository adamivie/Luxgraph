//! Roles, permissions and tokens (01 §15).

use std::collections::BTreeSet;

use compact_str::CompactString;
use lux_commands::Command;
use lux_core::rt::event::ClientKind;
use serde::{Deserialize, Serialize};

/// A permission string (`doc.edit`, `live.output`, …). Custom roles are sets of these.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Permission(pub CompactString);

impl Permission {
    /// Read doc, status, streams.
    pub const READ: &'static str = "read";
    /// Commands, undo.
    pub const DOC_EDIT: &'static str = "doc.edit";
    /// `live.set` / `live.trigger`.
    pub const LIVE_SET: &'static str = "live.set";
    /// Transport.
    pub const LIVE_TRANSPORT: &'static str = "live.transport";
    /// Clip / scene launch.
    pub const LIVE_LAUNCH: &'static str = "live.launch";
    /// Arm/disarm/dim/freeze/panic, identify, test patterns.
    pub const LIVE_OUTPUT: &'static str = "live.output";
    /// Blackout.
    pub const OUTPUT_BLACKOUT: &'static str = "output.blackout";
    /// Output configuration sub-permission (patching).
    pub const OUTPUTS_CONFIG: &'static str = "outputs.config";
    /// Safety configuration — never grantable to `Agent` / `CoPilot` (SC-08-1, ERRATA E22).
    pub const SAFETY_CONFIG: &'static str = "safety.config";
    /// Scan mode.
    pub const SCAN_RUN: &'static str = "scan.run";
    /// Open / new project.
    pub const PROJECT_OPEN: &'static str = "project.open";
    /// Save project.
    pub const PROJECT_SAVE: &'static str = "project.save";
    /// System config, shutdown, tokens.
    pub const SYS_ADMIN: &'static str = "sys.config";
    /// Show-lock toggle.
    pub const SHOW_LOCK: &'static str = "show_lock";

    /// Construct from a static name.
    #[must_use]
    pub const fn new_static(name: &'static str) -> Self {
        Self(CompactString::const_new(name))
    }
}

/// Built-in roles (01 §15.2). Custom roles are named permission sets in config.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Everything.
    Admin,
    /// Editing and live control.
    Editor,
    /// Live control only.
    Operator,
    /// Read only.
    Viewer,
    /// AI agent (MCP) default.
    Agent,
    /// In-process co-pilot (08).
    Copilot,
}

impl Role {
    /// Default permission set of a built-in role.
    #[must_use]
    pub fn default_permissions(self) -> BTreeSet<Permission> {
        use Permission as P;
        let names: &[&'static str] = match self {
            Self::Admin => &[
                P::READ,
                P::DOC_EDIT,
                P::LIVE_SET,
                P::LIVE_TRANSPORT,
                P::LIVE_LAUNCH,
                P::LIVE_OUTPUT,
                P::OUTPUT_BLACKOUT,
                P::OUTPUTS_CONFIG,
                P::SAFETY_CONFIG,
                P::SCAN_RUN,
                P::PROJECT_OPEN,
                P::PROJECT_SAVE,
                P::SYS_ADMIN,
                P::SHOW_LOCK,
            ],
            Self::Editor => &[
                P::READ,
                P::DOC_EDIT,
                P::LIVE_SET,
                P::LIVE_TRANSPORT,
                P::LIVE_LAUNCH,
                P::LIVE_OUTPUT,
                P::OUTPUT_BLACKOUT,
                P::OUTPUTS_CONFIG,
                P::SAFETY_CONFIG,
                P::SCAN_RUN,
                P::PROJECT_SAVE,
            ],
            Self::Operator => &[
                P::READ,
                P::LIVE_SET,
                P::LIVE_TRANSPORT,
                P::LIVE_LAUNCH,
                P::LIVE_OUTPUT,
                P::OUTPUT_BLACKOUT,
            ],
            Self::Viewer => &[P::READ],
            Self::Agent => &[
                P::READ,
                P::DOC_EDIT,
                P::LIVE_SET,
                P::LIVE_TRANSPORT,
                P::LIVE_LAUNCH,
            ],
            Self::Copilot => &[P::READ, P::LIVE_LAUNCH, P::LIVE_SET],
        };
        names.iter().map(|n| Permission::new_static(n)).collect()
    }
}

/// The effective grant of one connection, computed at `session.hello`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleGrant {
    /// Role name (built-in or custom).
    pub role: CompactString,
    /// Client kind.
    pub kind: ClientKind,
    /// Effective permissions.
    pub permissions: BTreeSet<Permission>,
}

impl RoleGrant {
    /// Build a grant; strips `safety.config` for `Agent` / `CoPilot` clients regardless of the
    /// role (01 §15.2).
    #[must_use]
    pub fn new(
        role: CompactString,
        kind: ClientKind,
        mut permissions: BTreeSet<Permission>,
    ) -> Self {
        if matches!(kind, ClientKind::Agent | ClientKind::CoPilot) {
            permissions.remove(&Permission::new_static(Permission::SAFETY_CONFIG));
        }
        Self {
            role,
            kind,
            permissions,
        }
    }

    /// `true` if `perm` is granted.
    #[must_use]
    pub fn allows(&self, perm: &str) -> bool {
        self.permissions.iter().any(|p| p.0 == perm)
    }
}

/// Permissions required by one command (01 §15.2 command-level authorization). Safety-relevant
/// paths additionally require `safety.config`; patching requires `outputs.config`.
#[must_use]
pub fn command_permissions(cmd: &Command) -> Vec<Permission> {
    let _ = cmd;
    unimplemented!("owner: api agent")
}

/// Verify a bearer token against the token store (constant-time on the hash, 01 §15.3).
pub trait TokenVerifier: Send + Sync {
    /// The grant for a valid token, `None` otherwise.
    fn verify(&self, token: &str, kind: ClientKind) -> Option<RoleGrant>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safety_config_never_reaches_agents() {
        let g = RoleGrant::new(
            "admin".into(),
            ClientKind::Agent,
            Role::Admin.default_permissions(),
        );
        assert!(!g.allows(Permission::SAFETY_CONFIG));
        assert!(g.allows(Permission::DOC_EDIT));
        let g = RoleGrant::new(
            "admin".into(),
            ClientKind::Studio,
            Role::Admin.default_permissions(),
        );
        assert!(g.allows(Permission::SAFETY_CONFIG));
    }
}
