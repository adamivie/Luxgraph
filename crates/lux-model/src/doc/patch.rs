//! 09 Part C patching data added in M1e: explicit/auto start addresses per port run (C.2),
//! controller model references for the controller-capability guardrails (S0808, S0809).
//! Data only: auto resolution is `lux_output::plan`, address tables are `lux_output::address`,
//! guardrails are `lux_output::guardrails`.
//!
//! **Owner:** patch agent (M1e).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Where a port run's first channel lands (09 C.2).
///
/// `Auto` runs are packed after the previous run on the port (honouring the controller's
/// [`PortAlignment`](super::output::PortAlignment)) and never overlap a pinned run: the resolver
/// skips any universe range claimed by a `Pin` (property-tested "auto never overlaps").
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StartAddress {
    /// Resolved by the output-plan compiler.
    #[default]
    Auto,
    /// Pinned by the user.
    Pin {
        /// Universe (protocol numbering: Art-Net 0-based 15-bit, sACN 1..=63999).
        universe: u16,
        /// 1-based channel (1..=512).
        channel: u16,
    },
}

impl StartAddress {
    /// True for [`StartAddress::Auto`] (serde `skip_serializing_if` helper: Auto runs keep
    /// their M0 byte form).
    #[must_use]
    pub fn is_auto(&self) -> bool {
        matches!(self, Self::Auto)
    }
}

/// Reference into the controller-model database (`lux_output::controller_db`, 09 C.4).
///
/// Unknown vendor/model pairs resolve to the generic capabilities (no split-pixel reassembly,
/// no port limit), so an old or hand-edited file never blocks a compile.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct ControllerModelRef {
    /// Vendor slug (`falcon`, `kulp`, `hinkspix`, `wled`, …).
    pub vendor: String,
    /// Model slug (`f16v4`, `k32a-b`, …).
    pub model: String,
}
