//! Shared diagnostics (01 §21).
//!
//! Every compile stage (stage, graph, mixer, output plan) and the project loader reports
//! problems as [`Diagnostic`]s. They are data, not errors: a Document with a broken graph still
//! loads and compiles, and the broken part renders black (spine principle 3, 01 D6).
//!
//! Codes are short stable strings namespaced by the owning spec, e.g. `"graph.type_mismatch"`,
//! `"S0801"` (03), `"E0401"` (04), `"E05-SEND-CYCLE"` (05), `"E0822"` (06).

use std::borrow::Cow;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::time::Epoch;

/// Diagnostic severity.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Severity {
    /// Informational (e.g. "unused pixels").
    Info,
    /// Something is probably wrong but output continues unchanged.
    Warning,
    /// The affected part (node, device, file) is disabled / rendered black.
    Error,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
        })
    }
}

/// A location inside a text source attached to a node (02 §10.3 `DiagLocation::ShaderSpan`):
/// the diagnostic's `target` is still the node, the span refines it to the user's shader
/// text. Lines are 1-based; `col` is the 1-based UTF-16 column (the editor's unit) and `len`
/// the length in UTF-16 code units (0 when unknown).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SourceSpan {
    /// 1-based line.
    pub line: u32,
    /// 1-based UTF-16 column.
    pub col: u32,
    /// Length in UTF-16 code units (0 = unknown / point).
    pub len: u32,
}

/// One compile/load/runtime diagnostic.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Diagnostic {
    /// Severity.
    pub severity: Severity,
    /// Stable machine-readable code (see module docs).
    pub code: Cow<'static, str>,
    /// Human-readable message (English, complete sentence fragment, no trailing period needed).
    pub message: String,
    /// What to highlight: a `DocPath` in its canonical text form
    /// (e.g. `/stage/props/01J…/model`) or a file path for loader diagnostics.
    /// Text (not `lux_model::DocPath`) because `lux-core` sits below `lux-model`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Related locations, same format as `target`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related: Vec<String>,
    /// Epoch of the compile that produced it (`Epoch::BOOT` for load-time diagnostics).
    #[serde(default)]
    pub epoch: Epoch,
    /// Source span inside the target's text (shader nodes, 02 §10.3). Boxed: most
    /// diagnostics have none, and it keeps `Diagnostic` small enough to return by value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<Box<SourceSpan>>,
}

impl Diagnostic {
    /// New diagnostic with no target.
    pub fn new(
        severity: Severity,
        code: impl Into<Cow<'static, str>>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            severity,
            code: code.into(),
            message: message.into(),
            target: None,
            related: Vec::new(),
            epoch: Epoch::BOOT,
            span: None,
        }
    }

    /// Error-severity diagnostic.
    pub fn error(code: impl Into<Cow<'static, str>>, message: impl Into<String>) -> Self {
        Self::new(Severity::Error, code, message)
    }

    /// Warning-severity diagnostic.
    pub fn warning(code: impl Into<Cow<'static, str>>, message: impl Into<String>) -> Self {
        Self::new(Severity::Warning, code, message)
    }

    /// Info-severity diagnostic.
    pub fn info(code: impl Into<Cow<'static, str>>, message: impl Into<String>) -> Self {
        Self::new(Severity::Info, code, message)
    }

    /// Sets the target location.
    #[must_use]
    pub fn with_target(mut self, target: impl Into<String>) -> Self {
        self.target = Some(target.into());
        self
    }

    /// Adds a related location.
    #[must_use]
    pub fn with_related(mut self, related: impl Into<String>) -> Self {
        self.related.push(related.into());
        self
    }

    /// Stamps the producing epoch.
    #[must_use]
    pub fn with_epoch(mut self, epoch: Epoch) -> Self {
        self.epoch = epoch;
        self
    }

    /// Sets the source span (see [`SourceSpan`]).
    #[must_use]
    pub fn with_span(mut self, span: SourceSpan) -> Self {
        self.span = Some(Box::new(span));
        self
    }

    /// True for [`Severity::Error`].
    #[must_use]
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}[{}]: {}", self.severity, self.code, self.message)?;
        if let Some(t) = &self.target {
            write!(f, " (at {t})")?;
        }
        if let Some(s) = &self.span {
            write!(f, " [{}:{}]", s.line, s.col)?;
        }
        Ok(())
    }
}

/// True if any diagnostic in `diags` is an error.
#[must_use]
pub fn has_errors(diags: &[Diagnostic]) -> bool {
    diags.iter().any(Diagnostic::is_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_and_display() {
        let d = Diagnostic::error("E0401", "overlapping channels")
            .with_target("/stage/controllers/X")
            .with_related("/stage/controllers/Y")
            .with_epoch(Epoch(3));
        assert_eq!(
            d.to_string(),
            "error[E0401]: overlapping channels (at /stage/controllers/X)"
        );
        assert!(d.is_error());
        assert!(has_errors(&[Diagnostic::info("I0440", "x"), d.clone()]));
        assert!(!has_errors(&[Diagnostic::warning("W0420", "x")]));
        let json = serde_json::to_string(&d).unwrap();
        let back: Diagnostic = serde_json::from_str(&json).unwrap();
        assert_eq!(back, d);
    }

    #[test]
    fn severity_orders_by_importance() {
        assert!(Severity::Error > Severity::Warning && Severity::Warning > Severity::Info);
    }
}
