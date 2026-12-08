//! Selections (03 §7): the text query language (every M1 atom, `| - & !`, parentheses and
//! node slices), its canonical rendering, and resolution to a [`PixelSet`].

use std::fmt::Write as _;
use std::sync::Arc;

use lux_core::id::{ControllerId, PropId};
use lux_model::doc::stage::{EmitterId, OrdF32, PortRun, SelectionExpr, SliceItem, Stage};

use crate::doc::SubPropId;
use crate::org::{flatten_group, member_pixels, strand_pixels, subprop_pixels};
use crate::pixel_table::PixelTable;
use crate::transform::props_under;

/// Half-open pixel range `[start, start + len)`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Range32 {
    /// First pixel.
    pub start: u32,
    /// Length.
    pub len: u32,
}

impl Range32 {
    /// One past the last pixel.
    #[must_use]
    pub const fn end(&self) -> u32 {
        self.start + self.len
    }
}

/// A resolved set of global pixel indices (03 §7.5; 02's `PixelSet`).
///
/// Resolution produces `Empty`, `All` or `Ranges`; `Bitset` when the result is fragmented
/// (typically `region` queries).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PixelSet {
    /// No pixels.
    Empty,
    /// All `n` pixels.
    All {
        /// Pixel count.
        n: u32,
    },
    /// Sorted, disjoint, merged ranges.
    Ranges(Arc<[Range32]>),
    /// Bitset over `n` pixels.
    Bitset {
        /// Pixel count.
        n: u32,
        /// Words (bit i of word w = pixel 64w + i).
        words: Arc<[u64]>,
    },
}

impl PixelSet {
    /// Normalises arbitrary ranges (sorts, merges, drops empties) into a set.
    #[must_use]
    pub fn from_ranges(mut ranges: Vec<Range32>, n: u32) -> Self {
        ranges.retain(|r| r.len > 0);
        ranges.sort_unstable();
        let mut merged: Vec<Range32> = Vec::with_capacity(ranges.len());
        for r in ranges {
            match merged.last_mut() {
                Some(last) if r.start <= last.end() => {
                    let end = last.end().max(r.end());
                    last.len = end - last.start;
                }
                _ => merged.push(r),
            }
        }
        match merged.as_slice() {
            [] => Self::Empty,
            [only] if only.start == 0 && only.len == n => Self::All { n },
            _ => Self::Ranges(merged.into()),
        }
    }

    /// Number of pixels in the set.
    #[must_use]
    pub fn len(&self) -> u32 {
        match self {
            Self::Empty => 0,
            Self::All { n } => *n,
            Self::Ranges(r) => r.iter().map(|r| r.len).sum(),
            Self::Bitset { words, .. } => words.iter().map(|w| w.count_ones()).sum(),
        }
    }

    /// True if no pixel is in the set.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Membership test (O(log r) for ranges, O(1) otherwise).
    #[must_use]
    pub fn contains(&self, i: u32) -> bool {
        match self {
            Self::Empty => false,
            Self::All { n } => i < *n,
            Self::Ranges(r) => {
                let k = r.partition_point(|x| x.end() <= i);
                r.get(k).is_some_and(|x| x.start <= i)
            }
            Self::Bitset { n, words } => {
                i < *n
                    && words
                        .get((i / 64) as usize)
                        .is_some_and(|w| w >> (i % 64) & 1 == 1)
            }
        }
    }

    /// Iterates maximal ranges in ascending order.
    pub fn iter_ranges(&self) -> Box<dyn Iterator<Item = Range32> + '_> {
        match self {
            Self::Empty => Box::new(std::iter::empty()),
            Self::All { n } => Box::new(
                (*n > 0)
                    .then_some(Range32 { start: 0, len: *n })
                    .into_iter(),
            ),
            Self::Ranges(r) => Box::new(r.iter().copied()),
            Self::Bitset { n, words } => {
                let n = *n;
                let mut i = 0u32;
                Box::new(std::iter::from_fn(move || {
                    let bit = |k: u32| {
                        words
                            .get((k / 64) as usize)
                            .is_some_and(|w| w >> (k % 64) & 1 == 1)
                    };
                    while i < n && !bit(i) {
                        i += 1;
                    }
                    if i >= n {
                        return None;
                    }
                    let start = i;
                    while i < n && bit(i) {
                        i += 1;
                    }
                    Some(Range32 {
                        start,
                        len: i - start,
                    })
                }))
            }
        }
    }
}

/// Selection parse error (diagnostic `S0204`, with the byte offset of the problem).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("selection syntax error at byte {pos}: {message}")]
pub struct SelectionParseError {
    /// Byte offset.
    pub pos: usize,
    /// Message.
    pub message: String,
}

impl SelectionParseError {
    /// Diagnostic code for reporting parse errors.
    pub const CODE: &'static str = "S0204";

    fn new(pos: usize, message: impl Into<String>) -> Self {
        Self {
            pos,
            message: message.into(),
        }
    }
}

/// Model type names accepted by `model:` (= [`PropModel::type_name`]).
///
/// [`PropModel::type_name`]: lux_model::doc::stage::PropModel::type_name
pub const MODEL_TYPES: [&str; 17] = [
    "line",
    "matrix",
    "arches",
    "circle",
    "tree",
    "star",
    "spinner",
    "icicles",
    "wreath",
    "window_frame",
    "candy_cane",
    "polyline",
    "custom_grid",
    "cube",
    "sphere",
    "point_cloud",
    "mesh",
];

/// Maximum nesting of `saved:` / `canvas:` references followed during resolution (deeper
/// references, including cycles, select nothing).
pub const MAX_SELECTION_DEPTH: u32 = 16;

/// Parses a selection query into an AST, resolving exact names to ids against `stage`
/// (03 §7.4; names are resolved once, globs stay dynamic).
///
/// Grammar (precedence `!` > `&` > `-` > `|`, all left-associative):
/// ```text
/// expr   = diff { "|" diff } ;
/// diff   = inter { "-" inter } ;
/// inter  = unary { "&" unary } ;
/// unary  = "!" unary | "(" expr ")" | atom ;
/// atom   = "all" | "none"
///        | "prop:" name [ "[" int [ ".." int ] "]" ]   (* node slice [a, b) of one prop *)
///        | "tag:" tagpat | "group:" name | "sub:" "Prop/Sub" | "assembly:" name
///        | ("model:" | "type:") modeltype | "canvas:" name | ("saved:" | "sel:") name
///        | ("port:" | "controller:") name "/" int | "strand:" name "/" int
///        | "region(" num "," num "," num "," num "," num "," num ")"   (* min xyz, max xyz *)
///        | "region:box(" … ")" ;
/// name   = bare | "\"" … "\"" ;   (* `*` / `?` glob only for prop:; `\` escapes *)
/// ```
/// Exact names match case-insensitively and must be unique. The canonical text
/// ([`render_selection`]) uses `model:`, `saved:`, `port:` and `region(…)`.
///
/// # Errors
/// [`SelectionParseError`] on syntax errors and unknown or ambiguous names.
pub fn parse_selection(text: &str, stage: &Stage) -> Result<SelectionExpr, SelectionParseError> {
    let tokens = lex(text)?;
    let mut p = Parser {
        tokens: &tokens,
        at: 0,
        stage,
        end: text.len(),
    };
    let expr = p.union()?;
    if let Some(t) = p.peek() {
        return Err(SelectionParseError::new(
            t.pos,
            format!("unexpected {}", t.kind.describe()),
        ));
    }
    Ok(expr)
}

#[derive(Clone, Debug, PartialEq)]
enum TokKind {
    Or,
    And,
    Minus,
    Not,
    Open,
    Close,
    /// `kind:` atom with its raw (glob-syntax) argument and an optional `/n` suffix after a
    /// quoted argument.
    Atom(String, String, Option<String>),
    /// Bare word without `:`.
    Word(String),
    /// Raw text between `[` and `]`.
    Slice(String),
    /// Raw text between `(` and `)` of `region(…)` / `region:box(…)`.
    Region(String),
}

impl TokKind {
    fn describe(&self) -> String {
        match self {
            Self::Or => "'|'".into(),
            Self::And => "'&'".into(),
            Self::Minus => "'-'".into(),
            Self::Not => "'!'".into(),
            Self::Open => "'('".into(),
            Self::Close => "')'".into(),
            Self::Atom(k, a, _) => format!("'{k}:{a}'"),
            Self::Word(w) => format!("'{w}'"),
            Self::Slice(s) => format!("'[{s}]'"),
            Self::Region(r) => format!("'region({r})'"),
        }
    }
}

#[derive(Clone, Debug)]
struct Tok {
    kind: TokKind,
    pos: usize,
}

fn is_bare(c: char) -> bool {
    !c.is_whitespace() && !matches!(c, '|' | '&' | '!' | '(' | ')' | '"' | ':' | '[' | ']')
}

type Chars<'a> = std::iter::Peekable<std::str::CharIndices<'a>>;

/// Reads raw text up to `close` (exclusive), consuming the delimiter.
fn raw_until(
    it: &mut Chars<'_>,
    open_pos: usize,
    close: char,
) -> Result<String, SelectionParseError> {
    let mut s = String::new();
    for (_, c) in it.by_ref() {
        if c == close {
            return Ok(s);
        }
        s.push(c);
    }
    Err(SelectionParseError::new(
        open_pos,
        format!("missing '{close}'"),
    ))
}

fn bare_word(it: &mut Chars<'_>) -> String {
    let mut word = String::new();
    while let Some(&(_, c)) = it.peek() {
        if !is_bare(c) {
            break;
        }
        word.push(c);
        it.next();
    }
    word
}

#[allow(clippy::too_many_lines)]
fn lex(text: &str) -> Result<Vec<Tok>, SelectionParseError> {
    let mut out = Vec::new();
    let mut it = text.char_indices().peekable();
    while let Some(&(pos, c)) = it.peek() {
        let single = match c {
            '|' => Some(TokKind::Or),
            '&' => Some(TokKind::And),
            '!' => Some(TokKind::Not),
            '(' => Some(TokKind::Open),
            ')' => Some(TokKind::Close),
            '-' => Some(TokKind::Minus),
            _ => None,
        };
        if c.is_whitespace() {
            it.next();
            continue;
        }
        if let Some(kind) = single {
            it.next();
            out.push(Tok { kind, pos });
            continue;
        }
        match c {
            '"' => {
                return Err(SelectionParseError::new(
                    pos,
                    "a quoted name must follow a `kind:` prefix",
                ));
            }
            '[' => {
                it.next();
                let s = raw_until(&mut it, pos, ']')?;
                out.push(Tok {
                    kind: TokKind::Slice(s),
                    pos,
                });
                continue;
            }
            ':' | ']' => return Err(SelectionParseError::new(pos, format!("unexpected '{c}'"))),
            _ => {}
        }
        let word = bare_word(&mut it);
        if word.eq_ignore_ascii_case("region")
            && let Some(&(open, '(')) = it.peek()
        {
            it.next();
            let s = raw_until(&mut it, open, ')')?;
            out.push(Tok {
                kind: TokKind::Region(s),
                pos,
            });
            continue;
        }
        if let Some(&(cpos, ':')) = it.peek() {
            it.next();
            let mut suffix = None;
            let arg = match it.peek() {
                Some(&(qpos, '"')) => {
                    it.next();
                    let mut arg = String::new();
                    let mut closed = false;
                    while let Some((_, c)) = it.next() {
                        match c {
                            '"' => {
                                closed = true;
                                break;
                            }
                            '\\' => match it.next() {
                                Some((_, '"')) => arg.push('"'),
                                Some((_, other)) => {
                                    arg.push('\\');
                                    arg.push(other);
                                }
                                None => arg.push('\\'),
                            },
                            other => arg.push(other),
                        }
                    }
                    if !closed {
                        return Err(SelectionParseError::new(qpos, "unterminated quoted name"));
                    }
                    if let Some(&(_, '/')) = it.peek() {
                        it.next();
                        suffix = Some(bare_word(&mut it));
                    }
                    arg
                }
                _ => bare_word(&mut it),
            };
            if arg.is_empty() {
                return Err(SelectionParseError::new(
                    cpos + 1,
                    format!("`{word}:` needs a name or pattern"),
                ));
            }
            if word.eq_ignore_ascii_case("region") && arg.eq_ignore_ascii_case("box") {
                if let Some(&(open, '(')) = it.peek() {
                    it.next();
                    let s = raw_until(&mut it, open, ')')?;
                    out.push(Tok {
                        kind: TokKind::Region(s),
                        pos,
                    });
                    continue;
                }
                return Err(SelectionParseError::new(pos, "expected `region:box(…)`"));
            }
            out.push(Tok {
                kind: TokKind::Atom(word, arg, suffix),
                pos,
            });
        } else {
            out.push(Tok {
                kind: TokKind::Word(word),
                pos,
            });
        }
    }
    Ok(out)
}

struct Parser<'a> {
    tokens: &'a [Tok],
    at: usize,
    stage: &'a Stage,
    end: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.at)
    }

    fn eat(&mut self, kind: &TokKind) -> bool {
        if self.peek().is_some_and(|t| &t.kind == kind) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn union(&mut self) -> Result<SelectionExpr, SelectionParseError> {
        let mut items = vec![self.diff()?];
        while self.eat(&TokKind::Or) {
            items.push(self.diff()?);
        }
        Ok(flatten(items, true))
    }

    fn diff(&mut self) -> Result<SelectionExpr, SelectionParseError> {
        let mut acc = self.inter()?;
        while self.eat(&TokKind::Minus) {
            let rhs = self.inter()?;
            acc = SelectionExpr::Diff(Box::new(acc), Box::new(rhs));
        }
        Ok(acc)
    }

    fn inter(&mut self) -> Result<SelectionExpr, SelectionParseError> {
        let mut items = vec![self.unary()?];
        while self.eat(&TokKind::And) {
            items.push(self.unary()?);
        }
        Ok(flatten(items, false))
    }

    fn unary(&mut self) -> Result<SelectionExpr, SelectionParseError> {
        let Some(tok) = self.peek().cloned() else {
            return Err(SelectionParseError::new(self.end, "expected a selection"));
        };
        self.at += 1;
        match tok.kind {
            TokKind::Not => Ok(SelectionExpr::Not(Box::new(self.unary()?))),
            TokKind::Open => {
                let e = self.union()?;
                if !self.eat(&TokKind::Close) {
                    let pos = self.peek().map_or(self.end, |t| t.pos);
                    return Err(SelectionParseError::new(pos, "expected ')'"));
                }
                Ok(e)
            }
            TokKind::Word(w) if w.eq_ignore_ascii_case("all") => Ok(SelectionExpr::All),
            TokKind::Word(w) if w.eq_ignore_ascii_case("none") => Ok(SelectionExpr::None),
            TokKind::Region(r) => region(tok.pos, &r),
            TokKind::Atom(kind, arg, suffix) => {
                let e = self.atom(tok.pos, &kind, arg, suffix)?;
                match self.peek().cloned() {
                    Some(Tok {
                        kind: TokKind::Slice(s),
                        pos,
                    }) => {
                        self.at += 1;
                        let SelectionExpr::Emitter(emitter) = e else {
                            return Err(SelectionParseError::new(
                                pos,
                                "a slice `[a..b]` must follow an exact `prop:` name",
                            ));
                        };
                        let (start, end) = slice(pos, &s)?;
                        Ok(SelectionExpr::Slice(SliceItem {
                            emitter,
                            start,
                            end,
                        }))
                    }
                    _ => Ok(e),
                }
            }
            other => Err(SelectionParseError::new(
                tok.pos,
                format!(
                    "expected `all`, `none`, an atom such as `prop:` or `tag:`, '!' or '(' but found {}",
                    other.describe()
                ),
            )),
        }
    }

    /// Exact, unique, case-insensitive name lookup over `items`.
    fn unique<'s, K: Copy>(
        pos: usize,
        what: &str,
        arg: &str,
        items: impl Iterator<Item = (K, &'s str)>,
    ) -> Result<K, SelectionParseError> {
        if has_glob(arg) {
            return Err(SelectionParseError::new(
                pos,
                format!("`{what}:` takes an exact name, not a pattern"),
            ));
        }
        let name = unescape_glob(arg);
        let lower = name.to_lowercase();
        let mut found = items.filter(|(_, n)| n.to_lowercase() == lower);
        match (found.next(), found.next()) {
            (Some((id, _)), None) => Ok(id),
            (None, _) => Err(SelectionParseError::new(
                pos,
                format!("no {what} is named {name:?}"),
            )),
            (Some(_), Some(_)) => Err(SelectionParseError::new(
                pos,
                format!("more than one {what} is named {name:?}"),
            )),
        }
    }

    /// `(name, n)` of `port:` / `strand:` arguments (`"Name"/n` or bare `Name/n`).
    fn name_and_index(
        pos: usize,
        kind: &str,
        arg: String,
        suffix: Option<String>,
    ) -> Result<(String, u32), SelectionParseError> {
        let (name, num) = match suffix {
            Some(s) => (arg, s),
            None => match arg.rsplit_once('/') {
                Some((a, b)) => (a.to_owned(), b.to_owned()),
                None => {
                    return Err(SelectionParseError::new(
                        pos,
                        format!("`{kind}:` needs `\"Name\"/number`"),
                    ));
                }
            },
        };
        let n = num.parse::<u32>().map_err(|_| {
            SelectionParseError::new(pos, format!("`{kind}:` index {num:?} is not a number"))
        })?;
        Ok((name, n))
    }

    #[allow(clippy::too_many_lines)]
    fn atom(
        &self,
        pos: usize,
        kind: &str,
        arg: String,
        suffix: Option<String>,
    ) -> Result<SelectionExpr, SelectionParseError> {
        let kind_lower = kind.to_ascii_lowercase();
        if suffix.is_some() && !matches!(kind_lower.as_str(), "port" | "controller" | "strand") {
            return Err(SelectionParseError::new(
                pos,
                format!("`{kind}:` does not take a `/n` suffix"),
            ));
        }
        let stage = self.stage;
        let props = || stage.props.iter().map(|(id, p)| (*id, p.name.as_str()));
        match kind_lower.as_str() {
            "prop" => {
                if has_glob(&arg) {
                    return Ok(SelectionExpr::NameGlob(arg.into()));
                }
                let id = Self::unique(pos, "prop", &arg, props())?;
                Ok(SelectionExpr::Emitter(EmitterId::Prop(id)))
            }
            "tag" => {
                let pat = arg.to_lowercase();
                if let Some(bad) = pat.chars().find(
                    |c| !matches!(c, 'a'..='z' | '0'..='9' | '_' | '-' | '/' | '.' | '*' | '?'),
                ) {
                    return Err(SelectionParseError::new(
                        pos,
                        format!("character {bad:?} is not allowed in a tag pattern"),
                    ));
                }
                Ok(SelectionExpr::Tag(pat.into()))
            }
            "group" => Ok(SelectionExpr::Group(Self::unique(
                pos,
                "group",
                &arg,
                stage.groups.iter().map(|(id, g)| (*id, g.name.as_str())),
            )?)),
            "assembly" => Ok(SelectionExpr::Assembly(Self::unique(
                pos,
                "assembly",
                &arg,
                stage
                    .assemblies
                    .iter()
                    .map(|(id, a)| (*id, a.name.as_str())),
            )?)),
            "canvas" => Ok(SelectionExpr::Canvas(Self::unique(
                pos,
                "canvas",
                &arg,
                stage.canvases.iter().map(|(id, c)| (*id, c.name.as_str())),
            )?)),
            "saved" | "sel" => Ok(SelectionExpr::Saved(Self::unique(
                pos,
                "saved selection",
                &arg,
                stage
                    .selections
                    .iter()
                    .map(|(id, s)| (*id, s.name.as_str())),
            )?)),
            "sub" => {
                let full: Vec<((PropId, SubPropId), String)> = stage
                    .subprops
                    .iter()
                    .filter_map(|(sid, sp)| {
                        let prop = stage.props.get(&sp.prop)?;
                        Some(((sp.prop, *sid), format!("{}/{}", prop.name, sp.name)))
                    })
                    .collect();
                let (p, s) = Self::unique(
                    pos,
                    "subprop",
                    &arg,
                    full.iter().map(|(k, n)| (*k, n.as_str())),
                )?;
                Ok(SelectionExpr::SubProp(p, s))
            }
            "model" | "type" => {
                let t = arg.to_ascii_lowercase();
                if MODEL_TYPES.contains(&t.as_str()) {
                    Ok(SelectionExpr::ModelType(t.into()))
                } else {
                    Err(SelectionParseError::new(
                        pos,
                        format!(
                            "unknown model type {arg:?} (one of {})",
                            MODEL_TYPES.join(", ")
                        ),
                    ))
                }
            }
            "port" | "controller" => {
                let (name, n) = Self::name_and_index(pos, kind, arg, suffix)?;
                let port = u16::try_from(n).map_err(|_| {
                    SelectionParseError::new(pos, format!("port {n} is out of range"))
                })?;
                let id = Self::unique(
                    pos,
                    "controller",
                    &name,
                    stage
                        .controllers
                        .iter()
                        .map(|(id, c)| (*id, c.name.as_str())),
                )?;
                Ok(SelectionExpr::ControllerPort(id, port))
            }
            "strand" => {
                let (name, n) = Self::name_and_index(pos, kind, arg, suffix)?;
                let id = Self::unique(pos, "prop", &name, props())?;
                Ok(SelectionExpr::Strand(EmitterId::Prop(id), n))
            }
            "fixture" | "id" => Err(SelectionParseError::new(
                pos,
                format!("`{kind}:` selections are not supported yet"),
            )),
            _ => Err(SelectionParseError::new(
                pos,
                format!("unknown selection kind `{kind}:`"),
            )),
        }
    }
}

/// Parses `a..b` (or `a` = `a..a+1`) of a slice.
fn slice(pos: usize, s: &str) -> Result<(u32, u32), SelectionParseError> {
    let num = |t: &str| {
        t.trim()
            .parse::<u32>()
            .map_err(|_| SelectionParseError::new(pos, format!("bad slice bound {:?}", t.trim())))
    };
    let (start, end) = match s.split_once("..") {
        Some((a, b)) => (num(a)?, num(b)?),
        None => {
            let a = num(s)?;
            (a, a.saturating_add(1))
        }
    };
    if end < start {
        return Err(SelectionParseError::new(
            pos,
            format!("slice {start}..{end} is reversed"),
        ));
    }
    Ok((start, end))
}

/// Parses the six numbers of `region(…)`.
fn region(pos: usize, s: &str) -> Result<SelectionExpr, SelectionParseError> {
    let v: Vec<f32> = s
        .split(',')
        .map(|t| {
            let t = t.trim();
            t.parse::<f32>()
                .ok()
                .filter(|f| f.is_finite())
                .ok_or_else(|| SelectionParseError::new(pos, format!("bad region number {t:?}")))
        })
        .collect::<Result<_, _>>()?;
    let [x0, y0, z0, x1, y1, z1] = v.as_slice() else {
        return Err(SelectionParseError::new(
            pos,
            format!(
                "region needs 6 numbers (min xyz, max xyz), found {}",
                v.len()
            ),
        ));
    };
    // Canonical −0 → +0 (OrdF32 compares bits).
    let c = |f: f32| OrdF32(if f == 0.0 { 0.0 } else { f });
    Ok(SelectionExpr::Region {
        min: [c(*x0), c(*y0), c(*z0)],
        max: [c(*x1), c(*y1), c(*z1)],
    })
}

/// Builds `Or`/`And`, flattening nested operators of the same kind.
fn flatten(items: Vec<SelectionExpr>, or: bool) -> SelectionExpr {
    let mut out = Vec::with_capacity(items.len());
    for e in items {
        match e {
            SelectionExpr::Or(v) if or => out.extend(v),
            SelectionExpr::And(v) if !or => out.extend(v),
            other => out.push(other),
        }
    }
    if out.len() == 1
        && let Some(e) = out.pop()
    {
        return e;
    }
    if or {
        SelectionExpr::Or(out)
    } else {
        SelectionExpr::And(out)
    }
}

fn has_glob(s: &str) -> bool {
    let mut esc = false;
    for c in s.chars() {
        if esc {
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else if c == '*' || c == '?' {
            return true;
        }
    }
    false
}

fn unescape_glob(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\'
            && let Some(n) = it.next()
        {
            out.push(n);
            continue;
        }
        out.push(c);
    }
    out
}

fn escape_glob(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        if matches!(c, '\\' | '*' | '?') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Glob match: `*` any run (including `/`), `?` one character, `\x` literal `x`. Callers
/// lowercase both sides for case-insensitive matching.
#[must_use]
pub fn glob_match(pattern: &str, text: &str) -> bool {
    #[derive(Clone, Copy)]
    enum P {
        Lit(char),
        Any,
        Star,
    }
    let mut pat = Vec::with_capacity(pattern.len());
    let mut it = pattern.chars();
    while let Some(c) = it.next() {
        pat.push(match c {
            '*' => P::Star,
            '?' => P::Any,
            '\\' => P::Lit(it.next().unwrap_or('\\')),
            c => P::Lit(c),
        });
    }
    let txt: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    let mut backtrack: Option<(usize, usize)> = None;
    while t < txt.len() {
        match pat.get(p) {
            Some(P::Star) => {
                backtrack = Some((p, t));
                p += 1;
            }
            Some(P::Any) => {
                p += 1;
                t += 1;
            }
            Some(P::Lit(c)) if *c == txt[t] => {
                p += 1;
                t += 1;
            }
            _ => match backtrack {
                Some((bp, bt)) => {
                    p = bp + 1;
                    t = bt + 1;
                    backtrack = Some((bp, bt + 1));
                }
                None => return false,
            },
        }
    }
    pat[p..].iter().all(|x| matches!(x, P::Star))
}

/// True if a lowercase tag pattern matches `tag` or one of its `/` ancestors' descendants
/// (`tag:roof` matches `roof` and `roof/left`, 03 §7.3).
#[must_use]
pub fn tag_matches(pattern: &str, tag: &str) -> bool {
    let tag = tag.to_lowercase();
    if glob_match(pattern, &tag) {
        return true;
    }
    tag.match_indices('/')
        .any(|(i, _)| glob_match(pattern, &tag[..i]))
}

/// Renders the canonical text form of an expression with current names (03 §7.4); the result
/// parses back to the same AST as long as names are unique. References to deleted entities
/// render as `kind:"<missing …>"` (which does not parse).
#[must_use]
pub fn render_selection(expr: &SelectionExpr, stage: &Stage) -> String {
    let mut out = String::new();
    render(expr, stage, &mut out, 0);
    out
}

fn quote(glob_text: &str, out: &mut String) {
    out.push('"');
    for c in glob_text.chars() {
        if c == '"' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
}

fn named(out: &mut String, kind: &str, name: Option<&str>, missing: &dyn std::fmt::Display) {
    out.push_str(kind);
    out.push(':');
    match name {
        Some(n) => quote(&escape_glob(n), out),
        None => quote(&format!("<missing {missing}>"), out),
    }
}

/// `level`: 0 = top, 1 = `|` operand / `-` left operand, 2 = `-` right operand, 3 = `&` or
/// `!` operand.
fn render(e: &SelectionExpr, stage: &Stage, out: &mut String, level: u8) {
    let prop_name = |id: &PropId| stage.props.get(id).map(|p| p.name.as_str());
    match e {
        SelectionExpr::All => out.push_str("all"),
        SelectionExpr::None => out.push_str("none"),
        SelectionExpr::Emitter(EmitterId::Prop(id)) => named(out, "prop", prop_name(id), id),
        SelectionExpr::Emitter(EmitterId::Fixture(id)) => {
            out.push_str("fixture:");
            quote(&id.to_string(), out);
        }
        SelectionExpr::NameGlob(g) => {
            out.push_str("prop:");
            quote(g, out);
        }
        SelectionExpr::Tag(t) => {
            out.push_str("tag:");
            out.push_str(t);
        }
        SelectionExpr::Group(id) => named(
            out,
            "group",
            stage.groups.get(id).map(|g| g.name.as_str()),
            id,
        ),
        SelectionExpr::Assembly(id) => named(
            out,
            "assembly",
            stage.assemblies.get(id).map(|a| a.name.as_str()),
            id,
        ),
        SelectionExpr::Canvas(id) => named(
            out,
            "canvas",
            stage.canvases.get(id).map(|c| c.name.as_str()),
            id,
        ),
        SelectionExpr::Saved(id) => named(
            out,
            "saved",
            stage.selections.get(id).map(|s| s.name.as_str()),
            id,
        ),
        SelectionExpr::SubProp(p, s) => {
            let full = match (prop_name(p), stage.subprops.get(s)) {
                (Some(pn), Some(sp)) => Some(format!("{pn}/{}", sp.name)),
                _ => None,
            };
            named(out, "sub", full.as_deref(), s);
        }
        SelectionExpr::ModelType(t) => {
            out.push_str("model:");
            out.push_str(t);
        }
        SelectionExpr::ControllerPort(c, port) => {
            named(
                out,
                "port",
                stage.controllers.get(c).map(|c| c.name.as_str()),
                c,
            );
            let _ = write!(out, "/{port}");
        }
        SelectionExpr::Strand(e, k) => {
            match e {
                EmitterId::Prop(id) => named(out, "strand", prop_name(id), id),
                EmitterId::Fixture(id) => named(out, "strand", None, id),
            }
            let _ = write!(out, "/{k}");
        }
        SelectionExpr::Slice(s) => {
            match s.emitter {
                EmitterId::Prop(id) => named(out, "prop", prop_name(&id), &id),
                EmitterId::Fixture(id) => named(out, "prop", None, &id),
            }
            let _ = write!(out, "[{}..{}]", s.start, s.end);
        }
        SelectionExpr::Region { min, max } => {
            let _ = write!(
                out,
                "region({}, {}, {}, {}, {}, {})",
                min[0].0, min[1].0, min[2].0, max[0].0, max[1].0, max[2].0
            );
        }
        SelectionExpr::Not(x) => {
            out.push('!');
            render(x, stage, out, 3);
        }
        SelectionExpr::Diff(a, b) => {
            let wrap = level >= 2;
            if wrap {
                out.push('(');
            }
            render(a, stage, out, 1);
            out.push_str(" - ");
            render(b, stage, out, 2);
            if wrap {
                out.push(')');
            }
        }
        SelectionExpr::And(v) | SelectionExpr::Or(v) => {
            let or = matches!(e, SelectionExpr::Or(_));
            let (sep, child, wrap_at) = if or { (" | ", 1, 1) } else { (" & ", 3, 3) };
            let wrap = level >= wrap_at || v.is_empty();
            if wrap {
                out.push('(');
            }
            if v.is_empty() {
                out.push_str(if or { "none" } else { "all" });
            }
            for (i, x) in v.iter().enumerate() {
                if i > 0 {
                    out.push_str(sep);
                }
                render(x, stage, out, child);
            }
            if wrap {
                out.push(')');
            }
        }
        _ => out.push_str("none"),
    }
}

/// Resolves an expression to a pixel set over `table` (03 §7.5). Emitter-granular atoms produce
/// ranges; a result with more than 64 ranges and more than `n / 64` ranges (typically a
/// `region`) is stored as a bitset. Emitters absent from the table (disabled, deleted) and
/// references to deleted entities select nothing.
#[must_use]
pub fn resolve(expr: &SelectionExpr, stage: &Stage, table: &PixelTable) -> PixelSet {
    let ranges = eval(expr, stage, table, 0);
    let n = table.len;
    if ranges.len() > 64 && ranges.len() as u64 > u64::from(n / 64) {
        let mut words = vec![0u64; n.div_ceil(64) as usize];
        for r in &ranges {
            for i in r.start..r.end().min(n) {
                words[(i / 64) as usize] |= 1 << (i % 64);
            }
        }
        return PixelSet::Bitset {
            n,
            words: words.into(),
        };
    }
    PixelSet::from_ranges(ranges, n)
}

fn emitter_ranges(
    stage: &Stage,
    table: &PixelTable,
    mut pred: impl FnMut(&lux_model::doc::stage::Prop) -> bool,
) -> Vec<Range32> {
    let mut out: Vec<Range32> = Vec::new();
    for (id, r) in table.emitter_ids.iter().zip(table.emitters.iter()) {
        let EmitterId::Prop(pid) = id else { continue };
        let Some(prop) = stage.props.get(pid) else {
            continue;
        };
        if r.len == 0 || !pred(prop) {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.end() == r.first => last.len += r.len,
            _ => out.push(Range32 {
                start: r.first,
                len: r.len,
            }),
        }
    }
    out
}

/// Normalised ranges of an arbitrary pixel list.
fn pixels_to_ranges(mut px: Vec<u32>) -> Vec<Range32> {
    px.sort_unstable();
    px.dedup();
    let mut out: Vec<Range32> = Vec::new();
    for p in px {
        match out.last_mut() {
            Some(last) if last.end() == p => last.len += 1,
            _ => out.push(Range32 { start: p, len: 1 }),
        }
    }
    out
}

/// Pixels of the controller port `(c, port)` per the document's port runs.
fn port_pixels(stage: &Stage, table: &PixelTable, c: ControllerId, port: u16) -> Vec<u32> {
    let Some(ctrl) = stage.controllers.get(&c) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for p in ctrl.ports.iter().filter(|p| p.index == port) {
        for run in &p.runs {
            let PortRun::String {
                emitter,
                string,
                nodes,
                ..
            } = run
            else {
                continue;
            };
            let Some(layout) = table
                .emitter_index(emitter)
                .and_then(|i| table.wire.get(i as usize))
            else {
                continue;
            };
            let Some(span) = layout.strings.get(usize::from(*string)) else {
                continue;
            };
            let (a, b) = match nodes {
                Some(r) => (r.start.min(span.len), r.end.min(span.len)),
                None => (0, span.len),
            };
            out.extend((a..b).filter_map(|k| layout.pixel_of(span.first_node.saturating_add(k))));
        }
    }
    out
}

fn eval(expr: &SelectionExpr, stage: &Stage, table: &PixelTable, depth: u32) -> Vec<Range32> {
    let n = table.len;
    let sub = |e: &SelectionExpr| eval(e, stage, table, depth);
    match expr {
        SelectionExpr::All => full(n),
        SelectionExpr::None => Vec::new(),
        SelectionExpr::Emitter(e) => table
            .emitter(e)
            .filter(|r| r.len > 0)
            .map(|r| {
                vec![Range32 {
                    start: r.first,
                    len: r.len,
                }]
            })
            .unwrap_or_default(),
        SelectionExpr::NameGlob(g) => {
            let g = g.to_lowercase();
            emitter_ranges(stage, table, |p| glob_match(&g, &p.name.to_lowercase()))
        }
        SelectionExpr::Tag(t) => {
            let t = t.to_lowercase();
            emitter_ranges(stage, table, |p| {
                p.tags.iter().any(|tag| tag_matches(&t, &tag.0))
            })
        }
        SelectionExpr::ModelType(t) => {
            let t = t.to_lowercase();
            emitter_ranges(stage, table, |p| p.model.type_name() == t)
        }
        SelectionExpr::Group(g) => pixels_to_ranges(
            flatten_group(stage, *g)
                .into_iter()
                .flat_map(|m| member_pixels(stage, table, m))
                .collect(),
        ),
        SelectionExpr::SubProp(p, s) => pixels_to_ranges(subprop_pixels(stage, table, *p, *s)),
        SelectionExpr::Assembly(a) => {
            let under: std::collections::HashSet<EmitterId> =
                props_under(stage, *a).into_iter().collect();
            emitter_ranges(stage, table, |p| under.contains(&EmitterId::Prop(p.id)))
        }
        SelectionExpr::Canvas(c) => match stage.canvases.get(c) {
            Some(canvas) if depth < MAX_SELECTION_DEPTH => {
                eval(&canvas.members, stage, table, depth + 1)
            }
            _ => Vec::new(),
        },
        SelectionExpr::Saved(s) => match stage.selections.get(s) {
            Some(saved) if depth < MAX_SELECTION_DEPTH => {
                eval(&saved.expr, stage, table, depth + 1)
            }
            _ => Vec::new(),
        },
        SelectionExpr::ControllerPort(c, port) => {
            pixels_to_ranges(port_pixels(stage, table, *c, *port))
        }
        SelectionExpr::Region { min, max } => {
            let mut out: Vec<Range32> = Vec::new();
            for i in 0..n {
                let Some(p) = table.position(i) else { continue };
                let inside = (0..3).all(|a| min[a].0 <= p[a] && p[a] <= max[a].0);
                if inside {
                    match out.last_mut() {
                        Some(last) if last.end() == i => last.len += 1,
                        _ => out.push(Range32 { start: i, len: 1 }),
                    }
                }
            }
            out
        }
        SelectionExpr::Strand(e, k) => {
            let Some(r) = table.emitter(e) else {
                return Vec::new();
            };
            if *k >= r.strand_count {
                return Vec::new();
            }
            pixels_to_ranges(strand_pixels(table, r.strand_first + k))
        }
        SelectionExpr::Slice(s) => {
            let Some(layout) = table
                .emitter_index(&s.emitter)
                .and_then(|i| table.wire.get(i as usize))
            else {
                return Vec::new();
            };
            let end = s.end.min(layout.node_count);
            pixels_to_ranges(
                (s.start.min(end)..end)
                    .filter_map(|w| layout.pixel_of(w))
                    .collect(),
            )
        }
        SelectionExpr::Diff(a, b) => intersect(&sub(a), &complement(&sub(b), n)),
        SelectionExpr::Not(x) => complement(&sub(x), n),
        SelectionExpr::And(v) => {
            let mut acc = full(n);
            for x in v {
                if acc.is_empty() {
                    break;
                }
                acc = intersect(&acc, &sub(x));
            }
            acc
        }
        SelectionExpr::Or(v) => {
            let mut acc = Vec::new();
            for x in v {
                acc = union(&acc, &sub(x));
            }
            acc
        }
        _ => Vec::new(),
    }
}

fn full(n: u32) -> Vec<Range32> {
    if n == 0 {
        Vec::new()
    } else {
        vec![Range32 { start: 0, len: n }]
    }
}

/// Union of two normalised (sorted, disjoint, non-touching) range lists.
fn union(a: &[Range32], b: &[Range32]) -> Vec<Range32> {
    let mut all: Vec<Range32> = a.iter().chain(b).copied().collect();
    all.sort_unstable();
    let mut out: Vec<Range32> = Vec::with_capacity(all.len());
    for r in all {
        match out.last_mut() {
            Some(last) if r.start <= last.end() => {
                let end = last.end().max(r.end());
                last.len = end - last.start;
            }
            _ => out.push(r),
        }
    }
    out
}

/// Intersection of two normalised range lists.
fn intersect(a: &[Range32], b: &[Range32]) -> Vec<Range32> {
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while let (Some(x), Some(y)) = (a.get(i), b.get(j)) {
        let start = x.start.max(y.start);
        let end = x.end().min(y.end());
        if start < end {
            out.push(Range32 {
                start,
                len: end - start,
            });
        }
        if x.end() < y.end() {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

/// Complement of a normalised range list within `[0, n)`.
fn complement(a: &[Range32], n: u32) -> Vec<Range32> {
    let mut out = Vec::with_capacity(a.len() + 1);
    let mut at = 0;
    for r in a {
        let start = r.start.min(n);
        if start > at {
            out.push(Range32 {
                start: at,
                len: start - at,
            });
        }
        at = at.max(r.end().min(n));
    }
    if at < n {
        out.push(Range32 {
            start: at,
            len: n - at,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn r(start: u32, len: u32) -> Range32 {
        Range32 { start, len }
    }

    #[test]
    fn normalisation() {
        assert_eq!(PixelSet::from_ranges(vec![], 10), PixelSet::Empty);
        assert_eq!(
            PixelSet::from_ranges(vec![r(5, 5), r(0, 5)], 10),
            PixelSet::All { n: 10 }
        );
        let s = PixelSet::from_ranges(vec![r(4, 2), r(0, 2), r(1, 2), r(9, 0)], 10);
        assert_eq!(s.iter_ranges().collect::<Vec<_>>(), [r(0, 3), r(4, 2)]);
        assert_eq!(s.len(), 5);
        assert!(s.contains(2) && !s.contains(3) && s.contains(5) && !s.contains(6));
    }

    #[test]
    fn bitset_ranges() {
        let s = PixelSet::Bitset {
            n: 70,
            words: Arc::from([0b1110u64, 1u64 << 3]),
        };
        assert_eq!(s.iter_ranges().collect::<Vec<_>>(), [r(1, 3), r(67, 1)]);
        assert_eq!(s.len(), 4);
        assert!(s.contains(67) && !s.contains(66));
    }

    proptest! {
        #[test]
        fn ranges_match_membership(rs in proptest::collection::vec((0u32..200, 0u32..20), 0..20)) {
            let ranges: Vec<Range32> = rs.iter().map(|&(s, l)| r(s, l)).collect();
            let set = PixelSet::from_ranges(ranges.clone(), 220);
            for i in 0..220 {
                let expect = ranges.iter().any(|x| x.start <= i && i < x.end());
                prop_assert_eq!(set.contains(i), expect);
            }
            prop_assert_eq!(set.len(), (0..220).filter(|&i| set.contains(i)).count() as u32);
        }
    }

    use std::collections::BTreeSet;

    use lux_model::doc::stage::{EmitterId, Prop};

    use crate::compile::StageCompiler;
    use crate::test_util::{line, pid, stage};

    fn demo_stage() -> Stage {
        let mut roof_l = line(1, "Roof Left", 10, 1, &["roof/left", "warm"]);
        roof_l.tags.push(lux_model::doc::stage::Tag("Front".into()));
        let roof_r = line(2, "Roof Right", 10, 1, &["roof/right"]);
        let arch = line(3, "Arch 1", 5, 1, &["arch"]);
        let arch2 = line(4, "Arch 2", 5, 1, &["arch", "warm"]);
        let mut off = line(5, "Off", 5, 1, &["roof"]);
        off.enabled = false;
        let star = line(6, "Star*", 3, 1, &[]);
        stage(vec![roof_l, roof_r, arch, arch2, off, star])
    }

    fn parse(text: &str) -> Result<SelectionExpr, SelectionParseError> {
        parse_selection(text, &demo_stage())
    }

    fn sel(text: &str) -> Vec<Range32> {
        let s = demo_stage();
        let c = StageCompiler::new().compile(&s);
        let e = parse_selection(text, &s).unwrap();
        resolve(&e, &s, c.table()).iter_ranges().collect()
    }

    fn em(n: u128) -> SelectionExpr {
        SelectionExpr::Emitter(EmitterId::Prop(pid(n)))
    }

    #[test]
    fn precedence_and_flattening() {
        // a | b & c = a | (b & c)
        assert_eq!(
            parse("all | none & tag:x").unwrap(),
            SelectionExpr::Or(vec![
                SelectionExpr::All,
                SelectionExpr::And(vec![SelectionExpr::None, SelectionExpr::Tag("x".into())])
            ])
        );
        assert_eq!(
            parse("(all | none) & !!tag:x").unwrap(),
            SelectionExpr::And(vec![
                SelectionExpr::Or(vec![SelectionExpr::All, SelectionExpr::None]),
                SelectionExpr::Not(Box::new(SelectionExpr::Not(Box::new(SelectionExpr::Tag(
                    "x".into()
                )))))
            ])
        );
        assert_eq!(
            parse("tag:a | (tag:b | tag:c)").unwrap(),
            SelectionExpr::Or(vec![
                SelectionExpr::Tag("a".into()),
                SelectionExpr::Tag("b".into()),
                SelectionExpr::Tag("c".into())
            ])
        );
        assert_eq!(parse("  ALL ").unwrap(), SelectionExpr::All);
    }

    #[test]
    fn prop_names_quoting_and_globs() {
        assert_eq!(parse(r#"prop:"roof left""#).unwrap(), em(1));
        assert_eq!(parse("prop:Arch").unwrap_err().pos, 0);
        assert_eq!(parse("tag:x | prop:Arch_1").unwrap_err().pos, 8);
        assert_eq!(
            parse(r#"prop:"Arch*""#).unwrap(),
            SelectionExpr::NameGlob("Arch*".into())
        );
        assert_eq!(parse(r#"prop:"Star\*""#).unwrap(), em(6));
        assert_eq!(parse(r#"prop:"Off""#).unwrap(), em(5));
        let err = parse(r#"prop:"Nope""#).unwrap_err();
        assert!(err.message.contains("Nope"), "{err}");
    }

    #[test]
    fn syntax_errors_have_positions() {
        let cases = [
            ("", 0),
            ("tag:a |", 7),
            ("(tag:a", 6),
            ("tag:a )", 6),
            ("tag:a - ", 8),
            ("prop:\"Off\"[3..1]", 10),
            ("region(1, 2)", 0),
            ("group:x", 0),
            ("tag:a[1..2]", 5),
            ("prop:\"open", 5),
            ("tag:", 4),
            ("tag:a b", 6),
            ("bogus:x", 0),
            ("tag:Ro#of", 0),
        ];
        for (text, pos) in cases {
            let e = parse(text).unwrap_err();
            assert_eq!(e.pos, pos, "{text:?}: {e}");
        }
    }

    #[test]
    fn globs_and_tags() {
        assert!(glob_match("arch*", "arch 12"));
        assert!(glob_match("a?c", "abc") && !glob_match("a?c", "abbc"));
        assert!(glob_match("*", "") && glob_match("**a", "a"));
        assert!(glob_match(r"star\*", "star*") && !glob_match(r"star\*", "starx"));
        assert!(glob_match("*b*c", "abxbc"));
        assert!(tag_matches("roof", "roof"));
        assert!(tag_matches("roof", "roof/left/top"));
        assert!(!tag_matches("roof", "roofline"));
        assert!(tag_matches("roof/*", "roof/left"));
        assert!(!tag_matches("roof/*", "roof"));
        assert!(tag_matches("front", "Front"));
    }

    #[test]
    fn resolution() {
        // Pixels: Roof Left 0..10, Roof Right 10..20, Arch 1 20..25, Arch 2 25..30, Star 30..33.
        assert_eq!(sel("all"), [r(0, 33)]);
        assert_eq!(sel("none"), []);
        assert_eq!(sel("tag:roof"), [r(0, 20)]);
        assert_eq!(sel("tag:roof/left"), [r(0, 10)]);
        assert_eq!(sel("tag:warm"), [r(0, 10), r(25, 5)]);
        assert_eq!(sel("tag:front"), [r(0, 10)]);
        assert_eq!(sel(r#"prop:"Arch*""#), [r(20, 10)]);
        assert_eq!(sel("tag:roof & !tag:warm"), [r(10, 10)]);
        assert_eq!(sel("!tag:arch"), [r(0, 20), r(30, 3)]);
        assert_eq!(sel(r#"prop:"Off" | tag:arch"#), [r(20, 10)]);
        assert_eq!(
            sel("tag:warm | tag:arch | prop:\"Star\\*\""),
            [r(0, 10), r(20, 13)]
        );
        let s = demo_stage();
        let c = StageCompiler::new().compile(&s);
        assert_eq!(
            resolve(&SelectionExpr::All, &s, c.table()),
            PixelSet::All { n: 33 }
        );
        assert_eq!(
            resolve(&SelectionExpr::And(vec![]), &s, c.table()),
            PixelSet::All { n: 33 }
        );
        assert_eq!(
            resolve(&SelectionExpr::Or(vec![]), &s, c.table()),
            PixelSet::Empty
        );
    }

    #[test]
    fn render_round_trips() {
        let s = demo_stage();
        for text in [
            "all",
            "none",
            "tag:roof | tag:arch & !tag:warm",
            "!(tag:a | tag:b) & (prop:\"Arch*\" | prop:\"Roof Left\")",
            "prop:\"Star\\*\"",
            "!!all",
        ] {
            let e = parse_selection(text, &s).unwrap();
            let rendered = render_selection(&e, &s);
            assert_eq!(
                parse_selection(&rendered, &s).unwrap(),
                e,
                "{text} → {rendered}"
            );
        }
        assert_eq!(
            render_selection(&parse("tag:a|tag:b&!tag:c").unwrap(), &s),
            "tag:a | tag:b & !tag:c"
        );
    }

    fn arb_expr() -> impl Strategy<Value = SelectionExpr> {
        let leaf = prop_oneof![
            Just(SelectionExpr::All),
            Just(SelectionExpr::None),
            (1u128..7).prop_map(em),
            prop_oneof![
                Just("roof"),
                Just("arch"),
                Just("warm"),
                Just("roof/left"),
                Just("nope")
            ]
            .prop_map(|t| SelectionExpr::Tag(t.into())),
            prop_oneof![Just("Arch*"), Just("*"), Just("R?of*")]
                .prop_map(|g| SelectionExpr::NameGlob(g.into())),
        ];
        leaf.prop_recursive(4, 24, 3, |inner| {
            prop_oneof![
                inner.clone().prop_map(|e| SelectionExpr::Not(Box::new(e))),
                proptest::collection::vec(inner.clone(), 2..4).prop_map(SelectionExpr::And),
                proptest::collection::vec(inner, 2..4).prop_map(SelectionExpr::Or),
            ]
        })
    }

    /// Per-pixel oracle: evaluates the expression on each pixel's prop independently.
    fn oracle(e: &SelectionExpr, prop: Option<&Prop>, i: u32, n: u32) -> bool {
        match e {
            SelectionExpr::All => i < n,
            SelectionExpr::None => false,
            SelectionExpr::Emitter(EmitterId::Prop(id)) => prop.is_some_and(|p| p.id == *id),
            SelectionExpr::Tag(t) => {
                prop.is_some_and(|p| p.tags.iter().any(|x| tag_matches(t, &x.0)))
            }
            SelectionExpr::NameGlob(g) => {
                prop.is_some_and(|p| glob_match(&g.to_lowercase(), &p.name.to_lowercase()))
            }
            SelectionExpr::Not(x) => !oracle(x, prop, i, n),
            SelectionExpr::And(v) => v.iter().all(|x| oracle(x, prop, i, n)),
            SelectionExpr::Or(v) => v.iter().any(|x| oracle(x, prop, i, n)),
            _ => false,
        }
    }

    proptest! {
        /// Resolution equals a per-pixel BTreeSet oracle; De Morgan, idempotence and
        /// commutativity hold on resolved sets; rendering round-trips.
        #[test]
        fn algebra_matches_oracle(a in arb_expr(), b in arb_expr()) {
            let s = demo_stage();
            let c = StageCompiler::new().compile(&s);
            let t = c.table();
            let n = t.len;
            let set = |e: &SelectionExpr| -> BTreeSet<u32> {
                let ps = resolve(e, &s, t);
                (0..n).filter(|&i| ps.contains(i)).collect()
            };
            let prop_of = |i: u32| {
                let e = t.topo[i as usize][0] as usize;
                match t.emitter_ids[e] { EmitterId::Prop(id) => s.props.get(&id), EmitterId::Fixture(_) => None }
            };
            let expect: BTreeSet<u32> = (0..n).filter(|&i| oracle(&a, prop_of(i), i, n)).collect();
            prop_assert_eq!(&set(&a), &expect);
            let not = |e: &SelectionExpr| SelectionExpr::Not(Box::new(e.clone()));
            prop_assert_eq!(
                set(&not(&SelectionExpr::And(vec![a.clone(), b.clone()]))),
                set(&SelectionExpr::Or(vec![not(&a), not(&b)]))
            );
            prop_assert_eq!(set(&SelectionExpr::Or(vec![a.clone(), a.clone()])), set(&a));
            prop_assert_eq!(
                set(&SelectionExpr::And(vec![a.clone(), b.clone()])),
                set(&SelectionExpr::And(vec![b.clone(), a.clone()]))
            );
            let ps = resolve(&a, &s, t);
            let is_bitset = matches!(ps, PixelSet::Bitset { .. });
            prop_assert!(!is_bitset);
            let text = render_selection(&a, &s);
            let back = parse_selection(&text, &s).unwrap();
            prop_assert_eq!(set(&back), set(&a), "{}", text);
        }
    }
    // ---------------------------------------------------------------- M1e atoms

    use lux_core::id::{AssemblyId, CanvasId, GroupId, SelectionId};
    use lux_model::doc::stage::NamedSelection;
    use smallvec::smallvec;

    use crate::doc::{
        Assembly, Canvas, Group, GroupBufferStyle, GroupMember, NodeRangeSet, SubProp,
        SubPropBuffer, SubPropNodes,
    };
    use crate::org::subprop_wire_nodes;
    use crate::test_util::{controller, matrix, port, with_controllers};

    const G: u128 = 100;
    const G2: u128 = 101;
    const SUB: u128 = 200;
    const ASM: u128 = 300;
    const ASM2: u128 = 301;
    const CANVAS: u128 = 400;
    const SAVED: u128 = 500;
    const SAVED_LOOP: u128 = 501;

    /// demo_stage plus a 3×4 matrix "Mat" (strands = strings), groups, a subprop, nested
    /// assemblies, a canvas, saved selections (one self-referencing) and a controller.
    fn org_stage() -> Stage {
        let mut s = demo_stage();
        let m = matrix(7, "Mat", 3, 4, 1);
        s.emitter_order.push_back(EmitterId::Prop(m.id));
        s.props.insert(m.id, m);
        let gid = GroupId::from_u128(G);
        let g2 = GroupId::from_u128(G2);
        s.groups.insert(
            gid,
            Group {
                id: gid,
                name: "Front Yard".into(),
                members: vec![
                    GroupMember::Emitter {
                        id: EmitterId::Prop(pid(3)),
                    },
                    GroupMember::Group { id: g2 },
                ],
                buffer: GroupBufferStyle::Default,
                tags: smallvec![],
            },
        );
        s.groups.insert(
            g2,
            Group {
                id: g2,
                name: "Inner".into(),
                members: vec![
                    GroupMember::SubProp {
                        prop: pid(1),
                        sub: SubPropId::from_u128(SUB),
                    },
                    GroupMember::Group { id: gid },
                ],
                buffer: GroupBufferStyle::Default,
                tags: smallvec![],
            },
        );
        s.subprops.insert(
            SubPropId::from_u128(SUB),
            SubProp {
                id: SubPropId::from_u128(SUB),
                prop: pid(1),
                name: "Tip".into(),
                nodes: SubPropNodes::Ranges {
                    nodes: NodeRangeSet(smallvec![2..4, 8..20]),
                },
                buffer: SubPropBuffer::Line,
            },
        );
        let a = AssemblyId::from_u128(ASM);
        let a2 = AssemblyId::from_u128(ASM2);
        s.assemblies.insert(
            a,
            Assembly {
                id: a,
                name: "House".into(),
                parent: None,
                transform: Default::default(),
                locked: false,
            },
        );
        s.assemblies.insert(
            a2,
            Assembly {
                id: a2,
                name: "Porch".into(),
                parent: Some(a),
                transform: Default::default(),
                locked: false,
            },
        );
        s.props.get_mut(&pid(2)).unwrap().parent = Some(a);
        s.props.get_mut(&pid(4)).unwrap().parent = Some(a2);
        s.canvases.insert(
            CanvasId::from_u128(CANVAS),
            Canvas {
                id: CanvasId::from_u128(CANVAS),
                name: "Roof Canvas".into(),
                members: SelectionExpr::Tag("roof".into()),
                projection: Default::default(),
                bounds: Default::default(),
                resolution: Default::default(),
                aspect: Default::default(),
                filter: None,
                footprint: Default::default(),
                edge: Default::default(),
            },
        );
        s.selections.insert(
            SelectionId::from_u128(SAVED),
            NamedSelection {
                id: SelectionId::from_u128(SAVED),
                name: "Warm Arches".into(),
                expr: SelectionExpr::And(vec![
                    SelectionExpr::Tag("arch".into()),
                    SelectionExpr::Tag("warm".into()),
                ]),
            },
        );
        s.selections.insert(
            SelectionId::from_u128(SAVED_LOOP),
            NamedSelection {
                id: SelectionId::from_u128(SAVED_LOOP),
                name: "Loop".into(),
                expr: SelectionExpr::Or(vec![
                    SelectionExpr::Saved(SelectionId::from_u128(SAVED_LOOP)),
                    SelectionExpr::Emitter(EmitterId::Prop(pid(6))),
                ]),
            },
        );
        let mut r = crate::test_util::run(2, 0);
        if let PortRun::String { nodes, .. } = &mut r {
            *nodes = Some(3..6);
        }
        with_controllers(
            s,
            vec![controller(
                1,
                vec![
                    port(1, vec![crate::test_util::run(3, 0), r]),
                    port(2, vec![crate::test_util::run(7, 1)]),
                ],
            )],
        )
    }

    fn org_sel(text: &str) -> Vec<Range32> {
        let s = org_stage();
        let c = StageCompiler::new().compile(&s);
        let e = parse_selection(text, &s).unwrap();
        resolve(&e, &s, c.table()).iter_ranges().collect()
    }

    #[test]
    fn m1_atoms_resolve() {
        // Pixels: Roof Left 0..10, Roof Right 10..20, Arch 1 20..25, Arch 2 25..30,
        // Star 30..33, Mat 33..45.
        assert_eq!(
            org_sel(r#"group:"front yard""#),
            [r(2, 2), r(8, 2), r(20, 5)]
        );
        assert_eq!(org_sel(r#"sub:"Roof Left/Tip""#), [r(2, 2), r(8, 2)]);
        assert_eq!(org_sel("assembly:House"), [r(10, 10), r(25, 5)]);
        assert_eq!(org_sel("assembly:Porch"), [r(25, 5)]);
        assert_eq!(org_sel("model:matrix"), [r(33, 12)]);
        assert_eq!(org_sel("type:line"), [r(0, 33)]);
        assert_eq!(org_sel(r#"canvas:"Roof Canvas""#), [r(0, 20)]);
        assert_eq!(org_sel(r#"saved:"Warm Arches""#), [r(25, 5)]);
        assert_eq!(org_sel("sel:Loop"), [r(30, 3)]);
        assert_eq!(org_sel(r#"port:"c1"/1"#), [r(13, 3), r(20, 5)]);
        assert_eq!(org_sel("controller:c1/2"), [r(37, 4)]);
        assert_eq!(org_sel(r#"strand:"Mat"/2"#), [r(41, 4)]);
        assert_eq!(org_sel(r#"prop:"Roof Left"[2..5]"#), [r(2, 3)]);
        assert_eq!(org_sel(r#"prop:"Roof Left"[7]"#), [r(7, 1)]);
        assert_eq!(org_sel("tag:roof - tag:warm"), [r(10, 10)]);
        assert_eq!(org_sel("tag:roof - tag:warm - prop:\"Roof Right\""), []);
        assert_eq!(org_sel("all - tag:roof | tag:warm"), [r(0, 10), r(20, 25)]);
        // Line n sits at y = n: region y ∈ [1.5, 3.5] → Roof Right (y=2) and Arch 1 (y=3).
        assert_eq!(org_sel("region(-10, 1.5, -1, 10, 3.5, 1)"), [r(10, 15)]);
        assert_eq!(org_sel("region:box(-10, 1.5, -1, 10, 3.5, 1)"), [r(10, 15)]);
    }

    #[test]
    fn m1_atom_errors() {
        let s = org_stage();
        for (text, pos) in [
            ("group:Nope", 0),
            ("group:\"Front*\"", 0),
            ("model:teapot", 0),
            ("port:c1", 0),
            ("port:\"c1\"/x", 0),
            ("strand:\"Mat\"", 0),
            ("tag:roof/2[1]", 10),
            ("group:\"Inner\"/3", 0),
            ("region(1,2,3,4,5,nan)", 0),
            ("region(1,2,3", 6),
        ] {
            let e = parse_selection(text, &s).unwrap_err();
            assert_eq!(e.pos, pos, "{text:?}: {e}");
        }
    }

    #[test]
    fn region_is_a_bitset_when_fragmented() {
        // 200 single-node props alternating y = 0 / y = 1: a y-band selects every other pixel.
        let props: Vec<Prop> = (0..200u128)
            .map(|i| {
                let mut p = line(1000 + i, &format!("p{i}"), 1, 1, &[]);
                p.transform.translation = [0.0, (i % 2) as f32, 0.0];
                p
            })
            .collect();
        let s = stage(props);
        let c = StageCompiler::new().compile(&s);
        let e = parse_selection("region(-1, 0.5, -1, 1, 1.5, 1)", &s).unwrap();
        let ps = resolve(&e, &s, c.table());
        assert!(matches!(ps, PixelSet::Bitset { .. }));
        assert_eq!(ps.len(), 100);
        assert!(ps.contains(1) && !ps.contains(0));
    }

    /// Canonical form the parser produces: same-kind And/Or children flattened.
    fn canon(e: SelectionExpr) -> SelectionExpr {
        match e {
            SelectionExpr::Or(v) => flatten(v.into_iter().map(canon).collect(), true),
            SelectionExpr::And(v) => flatten(v.into_iter().map(canon).collect(), false),
            SelectionExpr::Not(x) => SelectionExpr::Not(Box::new(canon(*x))),
            SelectionExpr::Diff(a, b) => {
                SelectionExpr::Diff(Box::new(canon(*a)), Box::new(canon(*b)))
            }
            other => other,
        }
    }

    fn arb_m1_expr() -> impl Strategy<Value = SelectionExpr> {
        let leaf = prop_oneof![
            arb_expr(),
            Just(SelectionExpr::Group(GroupId::from_u128(G))),
            Just(SelectionExpr::Group(GroupId::from_u128(G2))),
            Just(SelectionExpr::SubProp(pid(1), SubPropId::from_u128(SUB))),
            Just(SelectionExpr::Assembly(AssemblyId::from_u128(ASM))),
            Just(SelectionExpr::Assembly(AssemblyId::from_u128(ASM2))),
            prop_oneof![Just("line"), Just("matrix"), Just("tree")]
                .prop_map(|t| SelectionExpr::ModelType(t.into())),
            Just(SelectionExpr::Canvas(CanvasId::from_u128(CANVAS))),
            Just(SelectionExpr::Saved(SelectionId::from_u128(SAVED))),
            Just(SelectionExpr::Saved(SelectionId::from_u128(SAVED_LOOP))),
            (1u16..4).prop_map(|p| SelectionExpr::ControllerPort(cid_(1), p)),
            (prop_oneof![Just(1u128), Just(7)], 0u32..5)
                .prop_map(|(p, k)| SelectionExpr::Strand(EmitterId::Prop(pid(p)), k)),
            (prop_oneof![Just(1u128), Just(7)], 0u32..15, 0u32..6).prop_map(|(p, a, l)| {
                SelectionExpr::Slice(SliceItem {
                    emitter: EmitterId::Prop(pid(p)),
                    start: a,
                    end: a + l,
                })
            }),
            (
                prop::array::uniform3(-4i8..8),
                prop::array::uniform3(0i8..8)
            )
                .prop_map(|(a, d)| {
                    let f = |x: i8| OrdF32(f32::from(x) * 0.75);
                    SelectionExpr::Region {
                        min: a.map(f),
                        max: [0, 1, 2].map(|k| f(a[k].saturating_add(d[k]))),
                    }
                }),
        ];
        leaf.prop_recursive(4, 24, 3, |inner| {
            prop_oneof![
                inner.clone().prop_map(|e| SelectionExpr::Not(Box::new(e))),
                (inner.clone(), inner.clone())
                    .prop_map(|(a, b)| SelectionExpr::Diff(Box::new(a), Box::new(b))),
                proptest::collection::vec(inner.clone(), 2..4).prop_map(SelectionExpr::And),
                proptest::collection::vec(inner, 2..4).prop_map(SelectionExpr::Or),
            ]
        })
        .prop_map(canon)
    }

    fn cid_(n: u128) -> ControllerId {
        crate::test_util::cid(n)
    }

    /// Independent per-pixel oracle for every atom.
    fn oracle_m1(e: &SelectionExpr, s: &Stage, t: &PixelTable, i: u32, depth: u32) -> bool {
        let id = t.identity[i as usize];
        let emitter = t.emitter_ids[id.emitter as usize];
        let EmitterId::Prop(p) = emitter else {
            return false;
        };
        let prop = &s.props[&p];
        let rec = |x: &SelectionExpr| oracle_m1(x, s, t, i, depth);
        match e {
            SelectionExpr::All => true,
            SelectionExpr::None => false,
            SelectionExpr::Emitter(x) => *x == emitter,
            SelectionExpr::Tag(_) | SelectionExpr::NameGlob(_) => oracle(e, Some(prop), i, t.len),
            SelectionExpr::ModelType(m) => prop.model.type_name() == m.as_str(),
            SelectionExpr::Group(g) => flatten_group(s, *g).iter().any(|m| match m {
                crate::org::FlatMember::Emitter(x) => *x == emitter,
                crate::org::FlatMember::SubProp(pp, sp) => {
                    *pp == p && subprop_wire_nodes(s, t, *pp, *sp).contains(&id.wire)
                }
            }),
            SelectionExpr::SubProp(pp, sp) => {
                *pp == p && subprop_wire_nodes(s, t, *pp, *sp).contains(&id.wire)
            }
            SelectionExpr::Assembly(a) => {
                let mut cur = prop.parent;
                let mut hops = 0;
                while let Some(x) = cur {
                    if x == *a {
                        return true;
                    }
                    hops += 1;
                    if hops > 64 {
                        break;
                    }
                    cur = s.assemblies.get(&x).and_then(|y| y.parent);
                }
                false
            }
            SelectionExpr::Canvas(c) => {
                depth < MAX_SELECTION_DEPTH
                    && s.canvases
                        .get(c)
                        .is_some_and(|c| oracle_m1(&c.members, s, t, i, depth + 1))
            }
            SelectionExpr::Saved(x) => {
                depth < MAX_SELECTION_DEPTH
                    && s.selections
                        .get(x)
                        .is_some_and(|x| oracle_m1(&x.expr, s, t, i, depth + 1))
            }
            SelectionExpr::ControllerPort(c, port) => s.controllers[c]
                .ports
                .iter()
                .filter(|q| q.index == *port)
                .flat_map(|q| &q.runs)
                .any(|run| match run {
                    PortRun::String {
                        emitter: re,
                        string,
                        nodes,
                        ..
                    } if *re == emitter => {
                        let span = t.wire[id.emitter as usize].strings[usize::from(*string)];
                        let (a, b) = nodes.clone().map_or((0, span.len), |n| (n.start, n.end));
                        id.wire >= span.first_node + a
                            && id.wire < span.first_node + b.min(span.len)
                    }
                    _ => false,
                }),
            SelectionExpr::Region { min, max } => {
                let q = t.position(i).unwrap();
                (0..3).all(|a| min[a].0 <= q[a] && q[a] <= max[a].0)
            }
            SelectionExpr::Strand(x, k) => {
                *x == emitter && {
                    let r = &t.emitters[id.emitter as usize];
                    *k < r.strand_count && t.topo[i as usize][2] == r.strand_first + k
                }
            }
            SelectionExpr::Slice(sl) => {
                sl.emitter == emitter && sl.start <= id.wire && id.wire < sl.end
            }
            SelectionExpr::Diff(a, b) => rec(a) && !rec(b),
            SelectionExpr::Not(x) => !rec(x),
            SelectionExpr::And(v) => v.iter().all(rec),
            SelectionExpr::Or(v) => v.iter().any(rec),
            _ => false,
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(300))]

        /// `parse ∘ render` is the identity on canonical ASTs, and resolution agrees with the
        /// per-pixel oracle for every M1 atom.
        #[test]
        fn m1_parse_render_and_oracle(e in arb_m1_expr()) {
            let s = org_stage();
            let c = StageCompiler::new().compile(&s);
            let t = c.table();
            let text = render_selection(&e, &s);
            let back = parse_selection(&text, &s);
            prop_assert_eq!(back.as_ref(), Ok(&e), "{}", text);
            let ps = resolve(&e, &s, t);
            for i in 0..t.len {
                prop_assert_eq!(ps.contains(i), oracle_m1(&e, &s, t, i, 0), "pixel {} of {}", i, text);
            }
            prop_assert_eq!(ps.len(), (0..t.len).filter(|&i| ps.contains(i)).count() as u32);
        }
    }
}
