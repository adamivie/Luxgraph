//! Controller-model capabilities (09 C.4) used by the guardrails: split-pixel reassembly
//! (S0808) and per-port pixel limits (S0809). A small built-in table keyed by
//! [`ControllerModelRef`]; unknown models get [`ControllerCaps::GENERIC`].
//!
//! **Owner:** patch agent (M1e). Every entry cites the source it was verified against
//! ([`ControllerModelEntry::source`]); models are only added once verified, so the table is
//! deliberately small. A missing model never raises S0808/S0809 (no false alarms).

use lux_model::doc::patch::ControllerModelRef;

/// Capabilities of a controller model.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ControllerCaps {
    /// Can reassemble pixels split across universes (`UniverseLayout.split_pixels`).
    pub split_pixels: bool,
    /// Pixels per port at the default frame rate (`None` = unknown, no S0809).
    pub max_pixels_per_port: Option<u32>,
    /// Physical pixel ports.
    pub ports: Option<u16>,
}

impl ControllerCaps {
    /// Unknown model: no reassembly, no limits.
    pub const GENERIC: Self = Self {
        split_pixels: false,
        max_pixels_per_port: None,
        ports: None,
    };
}

/// One row of the built-in table.
#[derive(Copy, Clone, Debug)]
pub struct ControllerModelEntry {
    /// Vendor slug.
    pub vendor: &'static str,
    /// Model slug.
    pub model: &'static str,
    /// Capabilities.
    pub caps: ControllerCaps,
    /// Where the capabilities were verified (manual, source file).
    pub source: &'static str,
}

/// Built-in models.
pub const MODELS: &[ControllerModelEntry] = &[ControllerModelEntry {
    vendor: "wled",
    model: "wled",
    caps: ControllerCaps {
        // Each universe after the first restarts at channel 1 with whole pixels
        // (`MAX_3_CH_LEDS_PER_UNIVERSE` / `MAX_4_CH_LEDS_PER_UNIVERSE`); a pixel split across
        // universes is never reassembled. No fixed per-port pixel limit (depends on the MCU).
        split_pixels: false,
        max_pixels_per_port: None,
        ports: None,
    },
    source: "WLED wled00/e131.cpp, DMX_MODE_MULTIPLE_RGB/RGBW (main branch, 2026)",
}];

/// The table entry of `model`, if the model is known.
#[must_use]
pub fn entry_of(model: Option<&ControllerModelRef>) -> Option<&'static ControllerModelEntry> {
    let m = model?;
    MODELS.iter().find(|e| {
        e.vendor.eq_ignore_ascii_case(&m.vendor) && e.model.eq_ignore_ascii_case(&m.model)
    })
}

/// Capabilities of `model` (`None` = no model set → generic).
#[must_use]
pub fn caps_of(model: Option<&ControllerModelRef>) -> ControllerCaps {
    entry_of(model).map_or(ControllerCaps::GENERIC, |e| e.caps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_is_case_insensitive_and_unknown_is_generic() {
        let m = ControllerModelRef {
            vendor: "WLED".into(),
            model: "Wled".into(),
        };
        assert!(entry_of(Some(&m)).is_some());
        assert!(!caps_of(Some(&m)).split_pixels);
        let unknown = ControllerModelRef {
            vendor: "acme".into(),
            model: "x".into(),
        };
        assert!(entry_of(Some(&unknown)).is_none());
        assert_eq!(caps_of(Some(&unknown)), ControllerCaps::GENERIC);
        assert_eq!(caps_of(None), ControllerCaps::GENERIC);
        for e in MODELS {
            assert!(
                !e.source.is_empty(),
                "{} {} has no source",
                e.vendor,
                e.model
            );
        }
    }
}
