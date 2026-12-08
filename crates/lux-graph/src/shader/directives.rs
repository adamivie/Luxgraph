//! The `//! lux.*` directive grammar (02 §10.3, M1c-B1 §1.1).
//!
//! ```text
//! directive   = "//!" ws "lux." kind ws body EOL ;
//! kind        = "node" | "param" | "input" | "output" ;
//! node-body   = { attr } ;                 (* name="…" category="…" doc="…" loop_limit=N loop_budget=N *)
//! param-body  = IDENT ":" ptype [ "=" default ] { pattr } ;
//! ptype       = "f32" | "i32" | "u32" | "bool" | "color" | "vec2" | "vec3" | "vec4"
//!             | "enum" "(" IDENT { "," IDENT } ")" ;
//! default     = number | "true" | "false" | IDENT | "(" number { "," number } ")" | hexcolor ;
//! pattr       = "range" "(" number "," number ")" | "curve" "(" ("linear"|"log"|"exp") ")"
//!             | "label" "(" string ")" | "unit" "(" ("m"|"s"|"deg"|"hz"|"beats"|"%") ")"
//!             | "doc" "(" string ")" ;
//! input-body  = IDENT ":" ( "texture" [ "canvas" "(" ("default"|IDENT) ")" ] | "frame" ) ;
//! output-body = IDENT ":" "texture" [ "size" "(" uint "," uint ")" ] ;
//! attr        = IDENT "=" ( string | number ) ;
//! ```
//!
//! Other `//!` lines are documentation. The legacy `//! @param` / `@kind` grammar is a hard
//! `E0701` with a migration hint (§1.2); an unknown `lux.` kind or attribute is `W0703`
//! (ignored). Every directive and diagnostic carries a [`SourceSpan`] (1-based line, 1-based
//! UTF-16 column).

use lux_core::{Diagnostic, SourceSpan};
use smol_str::SmolStr;

use super::source_map::{utf16_col, utf16_len};
use crate::registry::{ParamCurve, Unit};

/// Default per-loop iteration limit (§7.1).
pub const DEFAULT_LOOP_LIMIT: u32 = 4096;
/// Largest `loop_limit`.
pub const MAX_LOOP_LIMIT: u32 = 65536;
/// Default per-invocation loop iteration budget (§7.1).
pub const DEFAULT_LOOP_BUDGET: u32 = 1 << 20;
/// Largest `loop_budget`.
pub const MAX_LOOP_BUDGET: u32 = 1 << 24;
/// Default Image output size.
pub const DEFAULT_IMAGE_SIZE: u32 = 512;

/// Declared param type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PType {
    /// `f32`.
    F32,
    /// `i32`.
    I32,
    /// `u32`.
    U32,
    /// `bool` (WGSL `u32` or `bool`).
    Bool,
    /// `color` (WGSL `vec4<f32>`, RGBW).
    Color,
    /// `vecN` (WGSL `vecN<f32>`).
    Vec(u8),
    /// `enum(a, b, …)` (WGSL `u32`).
    Enum(Vec<SmolStr>),
}

impl PType {
    /// Grammar spelling.
    #[must_use]
    pub fn name(&self) -> String {
        match self {
            Self::F32 => "f32".into(),
            Self::I32 => "i32".into(),
            Self::U32 => "u32".into(),
            Self::Bool => "bool".into(),
            Self::Color => "color".into(),
            Self::Vec(n) => format!("vec{n}"),
            Self::Enum(o) => format!("enum({})", o.join(", ")),
        }
    }
}

/// A param default.
#[derive(Clone, Debug, PartialEq)]
pub enum DefaultVal {
    /// Number.
    Num(f64),
    /// `true` / `false`.
    Bool(bool),
    /// Identifier (enum option).
    Ident(SmolStr),
    /// `(a, b, …)`.
    Tuple(Vec<f64>),
    /// `#rrggbb[aa]` (sRGB-encoded hex, decoded to linear).
    Hex([f32; 4]),
}

/// `//! lux.param`.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamDirective {
    /// Member name.
    pub name: SmolStr,
    /// Declared type.
    pub ty: PType,
    /// Default.
    pub default: Option<DefaultVal>,
    /// `range(a, b)` (absent: unbounded).
    pub range: Option<(f64, f64)>,
    /// UI curve.
    pub curve: ParamCurve,
    /// Label.
    pub label: Option<String>,
    /// Unit.
    pub unit: Unit,
    /// Doc.
    pub doc: Option<String>,
    /// Span of the directive line.
    pub span: SourceSpan,
}

/// Input kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputKind {
    /// `texture [canvas(id)]` (`None` = the default canvas).
    Texture(Option<SmolStr>),
    /// `frame` (Pixel only).
    Frame,
}

/// `//! lux.input`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputDirective {
    /// Port / global name.
    pub name: SmolStr,
    /// Kind.
    pub kind: InputKind,
    /// Span of the directive line.
    pub span: SourceSpan,
}

/// `//! lux.output`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputDirective {
    /// Port name.
    pub name: SmolStr,
    /// `size(W, H)`.
    pub size: Option<(u32, u32)>,
    /// Span of the directive line.
    pub span: SourceSpan,
}

/// `//! lux.node` attributes (merged over every `lux.node` line).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeDirective {
    /// `name`.
    pub name: Option<String>,
    /// `category`.
    pub category: Option<String>,
    /// `doc`.
    pub doc: Option<String>,
    /// `loop_limit` (default [`DEFAULT_LOOP_LIMIT`]).
    pub loop_limit: u32,
    /// `loop_budget` (default [`DEFAULT_LOOP_BUDGET`]).
    pub loop_budget: u32,
}

impl Default for NodeDirective {
    fn default() -> Self {
        Self {
            name: None,
            category: None,
            doc: None,
            loop_limit: DEFAULT_LOOP_LIMIT,
            loop_budget: DEFAULT_LOOP_BUDGET,
        }
    }
}

/// Every directive of a source plus the diagnostics of the directive pass.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Directives {
    /// Node attributes.
    pub node: NodeDirective,
    /// Params in declaration order.
    pub params: Vec<ParamDirective>,
    /// Inputs in declaration order.
    pub inputs: Vec<InputDirective>,
    /// Outputs.
    pub outputs: Vec<OutputDirective>,
    /// `E0701` / `W0703` with spans.
    pub diags: Vec<Diagnostic>,
}

impl Directives {
    /// The `lux.param` of member `name`.
    #[must_use]
    pub fn param(&self, name: &str) -> Option<&ParamDirective> {
        self.params.iter().find(|p| p.name == name)
    }

    /// Frame input names in declaration order.
    pub fn frames(&self) -> impl Iterator<Item = &InputDirective> {
        self.inputs.iter().filter(|i| i.kind == InputKind::Frame)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(SmolStr),
    Num(f64),
    Str(String),
    Hex([f32; 4]),
    Punct(char),
}

#[derive(Clone, Debug)]
struct Token {
    tok: Tok,
    /// Byte range within the line.
    start: usize,
    end: usize,
}

struct LineCx<'a> {
    line: &'a str,
    lineno: u32,
}

impl LineCx<'_> {
    fn span(&self, start: usize, end: usize) -> SourceSpan {
        let end = end.clamp(start, self.line.len());
        SourceSpan {
            line: self.lineno,
            col: utf16_col(self.line, start),
            len: utf16_len(self.line.get(start..end).unwrap_or("")),
        }
    }

    fn line_span(&self) -> SourceSpan {
        self.span(0, self.line.trim_end().len())
    }
}

fn srgb_to_lin(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn tokenize(line: &str, from: usize) -> Result<Vec<Token>, (usize, String)> {
    let b = line.as_bytes();
    let mut i = from;
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Token {
                tok: Tok::Ident(SmolStr::new(&line[start..i])),
                start,
                end: i,
            });
        } else if c.is_ascii_digit()
            || ((c == b'-' || c == b'+' || c == b'.')
                && b.get(i + 1)
                    .is_some_and(|d| d.is_ascii_digit() || *d == b'.'))
        {
            i += 1;
            while i < b.len()
                && (b[i].is_ascii_digit()
                    || b[i] == b'.'
                    || b[i] == b'e'
                    || b[i] == b'E'
                    || ((b[i] == b'-' || b[i] == b'+') && matches!(b[i - 1], b'e' | b'E')))
            {
                i += 1;
            }
            let text = &line[start..i];
            let v: f64 = text
                .parse()
                .map_err(|_| (start, format!("bad number {text:?}")))?;
            if !v.is_finite() {
                return Err((start, format!("number {text:?} is not finite")));
            }
            out.push(Token {
                tok: Tok::Num(v),
                start,
                end: i,
            });
        } else if c == b'"' {
            i += 1;
            let mut s = String::new();
            loop {
                let Some(ch) = line[i..].chars().next() else {
                    return Err((start, "unterminated string".into()));
                };
                i += ch.len_utf8();
                match ch {
                    '"' => break,
                    '\\' => {
                        let Some(e) = line[i..].chars().next() else {
                            return Err((start, "unterminated string".into()));
                        };
                        i += e.len_utf8();
                        s.push(match e {
                            'n' => '\n',
                            't' => '\t',
                            other => other,
                        });
                    }
                    other => s.push(other),
                }
            }
            out.push(Token {
                tok: Tok::Str(s),
                start,
                end: i,
            });
        } else if c == b'#' {
            i += 1;
            while i < b.len() && b[i].is_ascii_hexdigit() {
                i += 1;
            }
            let hex = &line[start + 1..i];
            if hex.len() != 6 && hex.len() != 8 {
                return Err((
                    start,
                    format!("bad hex colour #{hex} (use #rrggbb or #rrggbbaa)"),
                ));
            }
            let byte = |k: usize| u8::from_str_radix(&hex[2 * k..2 * k + 2], 16).unwrap_or(0);
            let ch = |k: usize| srgb_to_lin(f32::from(byte(k)) / 255.0);
            let a = if hex.len() == 8 {
                f32::from(byte(3)) / 255.0
            } else {
                1.0
            };
            out.push(Token {
                tok: Tok::Hex([ch(0), ch(1), ch(2), a]),
                start,
                end: i,
            });
        } else if matches!(c, b':' | b'=' | b'(' | b')' | b',') {
            i += 1;
            out.push(Token {
                tok: Tok::Punct(char::from(c)),
                start,
                end: i,
            });
        } else {
            let ch = line[i..].chars().next().unwrap_or('?');
            return Err((start, format!("unexpected character {ch:?}")));
        }
    }
    Ok(out)
}

/// Token cursor over one directive body.
struct Cur<'t> {
    toks: &'t [Token],
    at: usize,
    eol: usize,
}

type PErr = (usize, usize, String);

impl<'t> Cur<'t> {
    fn peek(&self) -> Option<&'t Token> {
        self.toks.get(self.at)
    }

    fn next(&mut self) -> Option<&'t Token> {
        let t = self.toks.get(self.at);
        self.at += 1;
        t
    }

    fn here(&self) -> (usize, usize) {
        self.peek()
            .map_or((self.eol, self.eol), |t| (t.start, t.end))
    }

    fn err<T>(&self, msg: impl Into<String>) -> Result<T, PErr> {
        let (s, e) = self.here();
        Err((s, e, msg.into()))
    }

    fn punct(&mut self, c: char) -> Result<(), PErr> {
        match self.peek() {
            Some(Token {
                tok: Tok::Punct(p), ..
            }) if *p == c => {
                self.at += 1;
                Ok(())
            }
            _ => self.err(format!("expected '{c}'")),
        }
    }

    fn eat_punct(&mut self, c: char) -> bool {
        self.punct(c).is_ok()
    }

    fn ident(&mut self) -> Result<SmolStr, PErr> {
        match self.peek() {
            Some(Token {
                tok: Tok::Ident(s), ..
            }) => {
                self.at += 1;
                Ok(s.clone())
            }
            _ => self.err("expected an identifier"),
        }
    }

    fn num(&mut self) -> Result<f64, PErr> {
        match self.peek() {
            Some(Token {
                tok: Tok::Num(v), ..
            }) => {
                self.at += 1;
                Ok(*v)
            }
            _ => self.err("expected a number"),
        }
    }

    fn string(&mut self) -> Result<String, PErr> {
        match self.peek() {
            Some(Token {
                tok: Tok::Str(s), ..
            }) => {
                self.at += 1;
                Ok(s.clone())
            }
            _ => self.err("expected a string"),
        }
    }

    fn done(&self) -> bool {
        self.at >= self.toks.len()
    }
}

/// `sha256` of `src` with every `//!` line blanked to an empty line (line count kept, so
/// spans stay valid): directive-only edits keep the hash, the emitted WGSL and the GPU
/// pipeline cache entry (M1c-B1 §2.2).
#[must_use]
pub fn semantic_hash(src: &str) -> [u8; 32] {
    let blanked = blank_directives(src);
    let mut out = [0u8; 32];
    out.copy_from_slice(&<sha2::Sha256 as sha2::Digest>::digest(blanked.as_bytes()));
    out
}

/// `src` with every `//!` line emptied (the newline kept).
#[must_use]
pub fn blank_directives(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for (k, line) in src.split('\n').enumerate() {
        if k > 0 {
            out.push('\n');
        }
        if !line.trim_start().starts_with("//!") {
            out.push_str(line);
        } else if line.ends_with('\r') {
            out.push('\r');
        }
    }
    out
}

/// Parses every directive of `src`.
#[must_use]
pub fn parse(src: &str) -> Directives {
    let mut d = Directives::default();
    for (k, raw) in src.split('\n').enumerate() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let lineno = u32::try_from(k + 1).unwrap_or(u32::MAX);
        let cx = LineCx { line, lineno };
        let indent = line.len() - line.trim_start().len();
        let Some(rest) = line[indent..].strip_prefix("//!") else {
            continue;
        };
        let body_at = indent + 3 + (rest.len() - rest.trim_start().len());
        let body = &line[body_at..];
        if let Some(legacy) = body.strip_prefix('@') {
            let word: String = legacy
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            d.diags.push(
                Diagnostic::error(
                    "E0701",
                    format!(
                        "legacy directive '@{word}' — use '//! lux.param NAME : TYPE = DEFAULT \
                         range(a,b)' (see docs/spec/02-node-graph.md §10.3)"
                    ),
                )
                .with_span(cx.line_span()),
            );
            continue;
        }
        let Some(after) = body.strip_prefix("lux.") else {
            // Documentation comment.
            continue;
        };
        let kind_at = body_at + 4;
        let kind: String = after
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        let toks = match tokenize(line, kind_at + kind.len()) {
            Ok(t) => t,
            Err((at, msg)) => {
                d.diags.push(
                    Diagnostic::error("E0701", format!("bad directive: {msg}"))
                        .with_span(cx.span(at, at + 1)),
                );
                continue;
            }
        };
        let mut cur = Cur {
            toks: &toks,
            at: 0,
            eol: line.len(),
        };
        let r = match kind.as_str() {
            "node" => parse_node(&mut cur, &cx, &mut d),
            "param" => parse_param(&mut cur, &cx, &mut d),
            "input" => parse_input(&mut cur, &cx, &mut d),
            "output" => parse_output(&mut cur, &cx, &mut d),
            _ => {
                d.diags.push(
                    Diagnostic::warning(
                        "W0703",
                        format!("unknown directive 'lux.{kind}' (ignored)"),
                    )
                    .with_span(cx.span(kind_at, kind_at + kind.len())),
                );
                Ok(())
            }
        };
        if let Err((s, e, msg)) = r {
            d.diags.push(
                Diagnostic::error("E0701", format!("bad 'lux.{kind}' directive: {msg}"))
                    .with_span(cx.span(s, e.max(s + 1))),
            );
        }
    }
    d
}

fn parse_node(cur: &mut Cur<'_>, cx: &LineCx<'_>, d: &mut Directives) -> Result<(), PErr> {
    while !cur.done() {
        let (ks, ke) = cur.here();
        let key = cur.ident()?;
        cur.punct('=')?;
        let (vs, ve) = cur.here();
        match key.as_str() {
            "name" => d.node.name = Some(cur.string()?),
            "category" => d.node.category = Some(cur.string()?),
            "doc" => d.node.doc = Some(cur.string()?),
            "loop_limit" | "loop_budget" => {
                let v = cur.num()?;
                let (max, slot) = if key == "loop_limit" {
                    (MAX_LOOP_LIMIT, &mut d.node.loop_limit)
                } else {
                    (MAX_LOOP_BUDGET, &mut d.node.loop_budget)
                };
                if v.fract() != 0.0 || v < 1.0 || v > f64::from(max) {
                    d.diags.push(
                        Diagnostic::error(
                            "E0701",
                            format!("{key} must be an integer in 1..={max} (got {v})"),
                        )
                        .with_span(cx.span(vs, ve)),
                    );
                } else {
                    *slot = v as u32;
                }
            }
            _ => {
                // Skip the value.
                cur.next();
                d.diags.push(
                    Diagnostic::warning(
                        "W0703",
                        format!("unknown lux.node attribute '{key}' (ignored)"),
                    )
                    .with_span(cx.span(ks, ke)),
                );
            }
        }
    }
    Ok(())
}

fn parse_ptype(cur: &mut Cur<'_>) -> Result<PType, PErr> {
    let t = cur.ident()?;
    Ok(match t.as_str() {
        "f32" => PType::F32,
        "i32" => PType::I32,
        "u32" => PType::U32,
        "bool" => PType::Bool,
        "color" => PType::Color,
        "vec2" => PType::Vec(2),
        "vec3" => PType::Vec(3),
        "vec4" => PType::Vec(4),
        "enum" => {
            cur.punct('(')?;
            let mut opts = vec![cur.ident()?];
            while cur.eat_punct(',') {
                let (os, oe) = cur.here();
                let o = cur.ident()?;
                // The param decoder matches option names case-insensitively
                // (`ParamKind::decode`): a repeat would be unreachable.
                if opts.iter().any(|p: &SmolStr| p.eq_ignore_ascii_case(&o)) {
                    return Err((os, oe, format!("duplicate enum option '{o}'")));
                }
                opts.push(o);
            }
            cur.punct(')')?;
            PType::Enum(opts)
        }
        other => {
            cur.at -= 1;
            return cur.err(format!(
                "unknown param type '{other}' (f32, i32, u32, bool, color, vec2, vec3, vec4, \
                 enum(...))"
            ));
        }
    })
}

fn parse_default(cur: &mut Cur<'_>) -> Result<DefaultVal, PErr> {
    let Some(t) = cur.peek() else {
        return cur.err("expected a default value");
    };
    Ok(match &t.tok {
        Tok::Num(v) => {
            cur.at += 1;
            DefaultVal::Num(*v)
        }
        Tok::Ident(s) if s == "true" || s == "false" => {
            cur.at += 1;
            DefaultVal::Bool(s == "true")
        }
        Tok::Ident(s) => {
            cur.at += 1;
            DefaultVal::Ident(s.clone())
        }
        Tok::Hex(c) => {
            cur.at += 1;
            DefaultVal::Hex(*c)
        }
        Tok::Punct('(') => {
            cur.at += 1;
            let mut v = vec![cur.num()?];
            while cur.eat_punct(',') {
                v.push(cur.num()?);
            }
            cur.punct(')')?;
            DefaultVal::Tuple(v)
        }
        _ => return cur.err("expected a default value"),
    })
}

fn parse_param(cur: &mut Cur<'_>, cx: &LineCx<'_>, d: &mut Directives) -> Result<(), PErr> {
    let (ns, ne) = cur.here();
    let name = cur.ident()?;
    cur.punct(':')?;
    let ty = parse_ptype(cur)?;
    let default = if cur.eat_punct('=') {
        Some(parse_default(cur)?)
    } else {
        None
    };
    let mut p = ParamDirective {
        name,
        ty,
        default,
        range: None,
        curve: ParamCurve::Linear,
        label: None,
        unit: Unit::None,
        doc: None,
        span: cx.line_span(),
    };
    while !cur.done() {
        let (ks, ke) = cur.here();
        let attr = cur.ident()?;
        cur.punct('(')?;
        match attr.as_str() {
            "range" => {
                let a = cur.num()?;
                cur.punct(',')?;
                let b = cur.num()?;
                if b < a {
                    cur.at -= 1;
                    return cur.err(format!("empty range({a}, {b})"));
                }
                p.range = Some((a, b));
            }
            "curve" => {
                let (cs, ce) = cur.here();
                p.curve = match cur.ident()?.as_str() {
                    "linear" => ParamCurve::Linear,
                    "log" => ParamCurve::Log,
                    "exp" => ParamCurve::Exp,
                    other => return Err((cs, ce, format!("unknown curve '{other}'"))),
                };
            }
            "label" => p.label = Some(cur.string()?),
            "doc" => p.doc = Some(cur.string()?),
            "unit" => {
                let (us, ue) = cur.here();
                let u = match cur.peek().map(|t| &t.tok) {
                    Some(Tok::Ident(s)) => s.to_string(),
                    Some(Tok::Str(s)) => s.clone(),
                    _ => String::new(),
                };
                cur.at += 1;
                p.unit = match u.as_str() {
                    "m" => Unit::StageMeters,
                    "s" => Unit::Seconds,
                    "deg" => Unit::Degrees,
                    "hz" => Unit::Hz,
                    "beats" => Unit::Beats,
                    "%" => Unit::Percent,
                    other => {
                        return Err((
                            us,
                            ue,
                            format!("unknown unit '{other}' (m, s, deg, hz, beats, \"%\")"),
                        ));
                    }
                };
            }
            _ => {
                // Skip to the closing parenthesis.
                while let Some(t) = cur.next() {
                    if t.tok == Tok::Punct(')') {
                        break;
                    }
                }
                cur.at -= 1;
                d.diags.push(
                    Diagnostic::warning(
                        "W0703",
                        format!("unknown lux.param attribute '{attr}' (ignored)"),
                    )
                    .with_span(cx.span(ks, ke)),
                );
            }
        }
        cur.punct(')')?;
    }
    if d.params.iter().any(|q| q.name == p.name) {
        d.diags.push(
            Diagnostic::error("E0701", format!("duplicate lux.param '{}'", p.name))
                .with_span(cx.span(ns, ne)),
        );
        return Ok(());
    }
    d.params.push(p);
    Ok(())
}

fn parse_input(cur: &mut Cur<'_>, cx: &LineCx<'_>, d: &mut Directives) -> Result<(), PErr> {
    let (ns, ne) = cur.here();
    let name = cur.ident()?;
    cur.punct(':')?;
    let (ks, ke) = cur.here();
    let kind = match cur.ident()?.as_str() {
        "texture" => {
            let mut canvas = None;
            if let Some(Token {
                tok: Tok::Ident(s), ..
            }) = cur.peek()
                && s == "canvas"
            {
                cur.at += 1;
                cur.punct('(')?;
                let c = cur.ident()?;
                cur.punct(')')?;
                if c != "default" {
                    canvas = Some(c);
                }
            }
            InputKind::Texture(canvas)
        }
        "frame" => InputKind::Frame,
        other => {
            return Err((
                ks,
                ke,
                format!("unknown input kind '{other}' (texture, frame)"),
            ));
        }
    };
    if !cur.done() {
        return cur.err("unexpected trailing tokens");
    }
    if d.inputs.iter().any(|i| i.name == name) {
        d.diags.push(
            Diagnostic::error("E0701", format!("duplicate lux.input '{name}'"))
                .with_span(cx.span(ns, ne)),
        );
        return Ok(());
    }
    d.inputs.push(InputDirective {
        name,
        kind,
        span: cx.line_span(),
    });
    Ok(())
}

fn parse_output(cur: &mut Cur<'_>, cx: &LineCx<'_>, d: &mut Directives) -> Result<(), PErr> {
    let name = cur.ident()?;
    cur.punct(':')?;
    let (ks, ke) = cur.here();
    let kind = cur.ident()?;
    if kind != "texture" {
        return Err((ks, ke, format!("unknown output kind '{kind}' (texture)")));
    }
    let mut size = None;
    if !cur.done() {
        let (ss, se) = cur.here();
        if cur.ident()? != "size" {
            return Err((ss, se, "expected size(W, H)".into()));
        }
        cur.punct('(')?;
        let (ws, we) = cur.here();
        let w = cur.num()?;
        cur.punct(',')?;
        let (hs, he) = cur.here();
        let h = cur.num()?;
        cur.punct(')')?;
        for (v, s, e) in [(w, ws, we), (h, hs, he)] {
            if v.fract() != 0.0 || v < 1.0 || v > f64::from(u32::MAX) {
                return Err((s, e, format!("size must be a positive integer (got {v})")));
            }
        }
        size = Some((w as u32, h as u32));
    }
    if !cur.done() {
        return cur.err("unexpected trailing tokens");
    }
    d.outputs.push(OutputDirective {
        name,
        size,
        span: cx.line_span(),
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn codes(d: &Directives) -> Vec<&str> {
        d.diags.iter().map(|x| x.code.as_ref()).collect()
    }

    #[test]
    fn every_production() {
        let d = parse(
            "//! lux.node name=\"Glow\" category=\"fx\" doc=\"d\" loop_limit=100 loop_budget=7\n\
             //! lux.param gain : f32 = 0.5 range(0, 2) curve(log) label(\"Gain\") unit(hz) doc(\"g\")\n\
             //! lux.param n: i32 = -3\n\
             //! lux.param on: bool = true\n\
             //! lux.param mode: enum(a, b, c) = b\n\
             //! lux.param tint: color = #ff0000\n\
             //! lux.param tint2: color = (1, 0.5, 0, 1)\n\
             //! lux.param dir: vec3 = (0, 1, 0) unit(m)\n\
             //! lux.param k: u32\n\
             //! lux.param pct: f32 = 50 unit(\"%\")\n\
             //! lux.input src : texture canvas(main)\n\
             //! lux.input other: texture canvas(default)\n\
             //! lux.input in0: frame\n\
             //! lux.output out: texture size(256, 128)\n\
             //! plain documentation\n",
        );
        assert!(d.diags.is_empty(), "{:?}", d.diags);
        assert_eq!(d.node.name.as_deref(), Some("Glow"));
        assert_eq!(d.node.category.as_deref(), Some("fx"));
        assert_eq!(d.node.loop_limit, 100);
        assert_eq!(d.node.loop_budget, 7);
        let g = d.param("gain").unwrap();
        assert_eq!(g.ty, PType::F32);
        assert_eq!(g.default, Some(DefaultVal::Num(0.5)));
        assert_eq!(g.range, Some((0.0, 2.0)));
        assert_eq!(g.curve, ParamCurve::Log);
        assert_eq!(g.label.as_deref(), Some("Gain"));
        assert_eq!(g.unit, Unit::Hz);
        assert_eq!(g.span.line, 2);
        assert_eq!(d.param("n").unwrap().default, Some(DefaultVal::Num(-3.0)));
        assert_eq!(d.param("on").unwrap().default, Some(DefaultVal::Bool(true)));
        assert_eq!(
            d.param("mode").unwrap().ty,
            PType::Enum(vec!["a".into(), "b".into(), "c".into()])
        );
        assert_eq!(
            d.param("mode").unwrap().default,
            Some(DefaultVal::Ident("b".into()))
        );
        assert_eq!(
            d.param("tint").unwrap().default,
            Some(DefaultVal::Hex([1.0, 0.0, 0.0, 1.0]))
        );
        assert_eq!(
            d.param("dir").unwrap().default,
            Some(DefaultVal::Tuple(vec![0.0, 1.0, 0.0]))
        );
        assert_eq!(d.param("dir").unwrap().unit, Unit::StageMeters);
        assert_eq!(d.param("k").unwrap().default, None);
        assert_eq!(d.param("pct").unwrap().unit, Unit::Percent);
        assert_eq!(d.inputs[0].kind, InputKind::Texture(Some("main".into())));
        assert_eq!(d.inputs[1].kind, InputKind::Texture(None));
        assert_eq!(d.inputs[2].kind, InputKind::Frame);
        assert_eq!(d.outputs[0].size, Some((256, 128)));
    }

    #[test]
    fn legacy_directive_hint() {
        let d = parse("// x\n//! @param gain: f32 = 0.5 [0, 2]\n//! @kind field\n");
        assert_eq!(codes(&d), ["E0701", "E0701"]);
        assert_eq!(
            d.diags[0].message,
            "legacy directive '@param' — use '//! lux.param NAME : TYPE = DEFAULT range(a,b)' \
             (see docs/spec/02-node-graph.md §10.3)"
        );
        assert_eq!(d.diags[0].span.as_deref().copied().unwrap().line, 2);
        assert_eq!(d.diags[0].span.as_deref().copied().unwrap().col, 1);
        assert!(d.diags[1].message.contains("'@kind'"));
    }

    #[test]
    fn unknown_kind_and_attribute_warn() {
        let d = parse("//! lux.frobnicate x\n//! lux.param a: f32 wobble(3)\n//! lux.node foo=1\n");
        assert_eq!(codes(&d), ["W0703", "W0703", "W0703"]);
        assert_eq!(
            d.diags[0].span.as_deref().copied().unwrap(),
            SourceSpan {
                line: 1,
                col: 9,
                len: 10
            }
        );
        // The param itself still parses.
        assert!(d.param("a").is_some());
        assert_eq!(d.diags[1].span.as_deref().copied().unwrap().col, 22);
    }

    #[test]
    fn loop_limit_bounds() {
        for (v, ok) in [
            ("0", false),
            ("65537", false),
            ("65536", true),
            ("1", true),
            ("2.5", false),
        ] {
            let d = parse(&format!("//! lux.node loop_limit={v}\n"));
            assert_eq!(d.diags.is_empty(), ok, "{v}: {:?}", d.diags);
            if !ok {
                assert_eq!(d.diags[0].code, "E0701");
                // Span at the value.
                assert_eq!(d.diags[0].span.as_deref().copied().unwrap().col, 25);
            }
        }
        let d = parse("//! lux.node loop_budget=16777216\n");
        assert!(d.diags.is_empty());
        assert_eq!(d.node.loop_budget, 1 << 24);
        let d = parse("//! lux.node loop_budget=16777217\n");
        assert_eq!(codes(&d), ["E0701"]);
    }

    #[test]
    fn errors_carry_spans() {
        let d = parse("\n  //! lux.param gain f32\n");
        assert_eq!(codes(&d), ["E0701"]);
        let s = d.diags[0].span.as_deref().copied().unwrap();
        assert_eq!((s.line, s.col), (2, 22));
        let d = parse("//! lux.param x: float\n");
        assert!(d.diags[0].message.contains("unknown param type 'float'"));
        assert_eq!(d.diags[0].span.as_deref().copied().unwrap().col, 18);
        let d = parse("//! lux.param x: f32 range(2, 1)\n");
        assert_eq!(codes(&d), ["E0701"]);
        let d = parse("//! lux.param é: f32\n");
        assert_eq!(codes(&d), ["E0701"]);
    }

    #[test]
    fn semantic_hash_ignores_directives() {
        let a =
            "//! lux.param g: f32 = 1 range(0, 2)\nfn field(c: LuxCtx) -> f32 { return 1.0; }\n";
        let b = "//! lux.param g: f32 = 1 range(0, 9) label(\"G\")\nfn field(c: LuxCtx) -> f32 { return 1.0; }\n";
        let c =
            "//! lux.param g: f32 = 1 range(0, 2)\nfn field(c: LuxCtx) -> f32 { return 2.0; }\n";
        assert_eq!(semantic_hash(a), semantic_hash(b));
        assert_ne!(semantic_hash(a), semantic_hash(c));
        assert_eq!(blank_directives(a).lines().count(), a.lines().count());
    }
}
