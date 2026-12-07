//! Selections (03 §7): text query parsing (M0: `all`, `prop:`, `tag:` with `| & !` and
//! parentheses) and resolution to a [`PixelSet`].

use std::sync::Arc;

use lux_model::doc::stage::{EmitterId, SelectionExpr, Stage};

use crate::pixel_table::PixelTable;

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
/// M0 resolution produces `Empty`, `All` or `Ranges`; `Bitset` is used for region queries (M1).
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

/// Parses an M0 selection query into an AST, resolving exact prop names to ids against `stage`
/// (03 §7.4; names are resolved once, globs stay dynamic).
///
/// Grammar (precedence `!` > `&` > `|`, all left-associative):
/// ```text
/// expr  = inter { "|" inter } ;
/// inter = unary { "&" unary } ;
/// unary = "!" unary | "(" expr ")" | atom ;
/// atom  = "all" | "none" | "prop:" name | "tag:" tagpat ;
/// name  = bare | "\"" … "\"" ;    (* `*` and `?` glob; `\` escapes inside globs *)
/// ```
/// `prop:` with an exact name (no unescaped `*`/`?`) must match exactly one prop,
/// case-insensitively; `tag:roof` matches `roof` and `roof/…`.
///
/// # Errors
/// [`SelectionParseError`] on syntax errors, unknown or ambiguous exact prop names, and
/// selection features outside M0 (groups, regions, slices, `-`, …).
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
    Not,
    Open,
    Close,
    /// `kind:` atom with its raw (glob-syntax) argument.
    Atom(String, String),
    /// Bare word without `:`.
    Word(String),
}

impl TokKind {
    fn describe(&self) -> String {
        match self {
            Self::Or => "'|'".into(),
            Self::And => "'&'".into(),
            Self::Not => "'!'".into(),
            Self::Open => "'('".into(),
            Self::Close => "')'".into(),
            Self::Atom(k, a) => format!("'{k}:{a}'"),
            Self::Word(w) => format!("'{w}'"),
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
                    "a quoted name must follow `prop:`",
                ));
            }
            '[' => {
                return Err(SelectionParseError::new(
                    pos,
                    "slices (`[…]`) are not supported yet",
                ));
            }
            ':' | ']' => return Err(SelectionParseError::new(pos, format!("unexpected '{c}'"))),
            _ => {}
        }
        let mut word = String::new();
        while let Some(&(_, c)) = it.peek() {
            if !is_bare(c) {
                break;
            }
            word.push(c);
            it.next();
        }
        if word == "-" {
            return Err(SelectionParseError::new(
                pos,
                "the difference operator '-' is not supported yet; write `a & !b`",
            ));
        }
        if let Some(&(cpos, ':')) = it.peek() {
            it.next();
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
                    arg
                }
                _ => {
                    let mut arg = String::new();
                    while let Some(&(_, c)) = it.peek() {
                        if !is_bare(c) {
                            break;
                        }
                        arg.push(c);
                        it.next();
                    }
                    arg
                }
            };
            if arg.is_empty() {
                return Err(SelectionParseError::new(
                    cpos + 1,
                    format!("`{word}:` needs a name or pattern"),
                ));
            }
            out.push(Tok {
                kind: TokKind::Atom(word, arg),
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
        let mut items = vec![self.inter()?];
        while self.eat(&TokKind::Or) {
            items.push(self.inter()?);
        }
        Ok(flatten(items, true))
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
            TokKind::Atom(kind, arg) => self.atom(tok.pos, &kind, arg),
            other => Err(SelectionParseError::new(
                tok.pos,
                format!(
                    "expected `all`, `none`, `prop:`, `tag:`, '!' or '(' but found {}",
                    other.describe()
                ),
            )),
        }
    }

    fn atom(
        &self,
        pos: usize,
        kind: &str,
        arg: String,
    ) -> Result<SelectionExpr, SelectionParseError> {
        match kind.to_ascii_lowercase().as_str() {
            "prop" => {
                if has_glob(&arg) {
                    return Ok(SelectionExpr::NameGlob(arg.into()));
                }
                let name = unescape_glob(&arg);
                let lower = name.to_lowercase();
                let mut found = self
                    .stage
                    .props
                    .iter()
                    .filter(|(_, p)| p.name.to_lowercase() == lower);
                match (found.next(), found.next()) {
                    (Some((id, _)), None) => Ok(SelectionExpr::Emitter(EmitterId::Prop(*id))),
                    (None, _) => Err(SelectionParseError::new(
                        pos,
                        format!("no prop is named {name:?}"),
                    )),
                    (Some(_), Some(_)) => Err(SelectionParseError::new(
                        pos,
                        format!("more than one prop is named {name:?}"),
                    )),
                }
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
            "fixture" | "group" | "sub" | "assembly" | "type" | "canvas" | "sel" | "controller"
            | "strand" | "region" | "id" => Err(SelectionParseError::new(
                pos,
                format!("`{kind}:` selections are not supported yet (M0: all, none, prop:, tag:)"),
            )),
            _ => Err(SelectionParseError::new(
                pos,
                format!("unknown selection kind `{kind}:`"),
            )),
        }
    }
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

/// Renders the canonical text form of an expression with current prop names (03 §7.4); the
/// result parses back to the same AST as long as prop names are unique.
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

/// `level`: 0 = top/or operand, 1 = and operand, 2 = not operand.
fn render(e: &SelectionExpr, stage: &Stage, out: &mut String, level: u8) {
    match e {
        SelectionExpr::All => out.push_str("all"),
        SelectionExpr::None => out.push_str("none"),
        SelectionExpr::Emitter(EmitterId::Prop(id)) => {
            out.push_str("prop:");
            let name = stage
                .props
                .get(id)
                .map_or_else(|| format!("<missing prop {id}>"), |p| p.name.clone());
            quote(&escape_glob(&name), out);
        }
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
        SelectionExpr::Not(x) => {
            out.push('!');
            render(x, stage, out, 2);
        }
        SelectionExpr::And(v) | SelectionExpr::Or(v) => {
            let or = matches!(e, SelectionExpr::Or(_));
            let (sep, my_level) = if or { (" | ", 0) } else { (" & ", 1) };
            let wrap = level > my_level || v.is_empty();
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
                render(x, stage, out, my_level + 1);
            }
            if wrap {
                out.push(')');
            }
        }
        _ => out.push_str("none"),
    }
}

/// Resolves an expression to a pixel set over `table` (03 §7.5). M0 atoms are emitter-granular,
/// so the result is `Empty`, `All` or `Ranges`. Emitters absent from the table (disabled,
/// deleted) select nothing; expression kinds this milestone does not know select nothing.
#[must_use]
pub fn resolve(expr: &SelectionExpr, stage: &Stage, table: &PixelTable) -> PixelSet {
    let ranges = eval(expr, stage, table);
    PixelSet::from_ranges(ranges, table.len)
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

fn eval(expr: &SelectionExpr, stage: &Stage, table: &PixelTable) -> Vec<Range32> {
    let n = table.len;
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
        SelectionExpr::Not(x) => complement(&eval(x, stage, table), n),
        SelectionExpr::And(v) => {
            let mut acc = full(n);
            for x in v {
                if acc.is_empty() {
                    break;
                }
                acc = intersect(&acc, &eval(x, stage, table));
            }
            acc
        }
        SelectionExpr::Or(v) => {
            let mut acc = Vec::new();
            for x in v {
                acc = union(&acc, &eval(x, stage, table));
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
            ("tag:a - tag:b", 6),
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
}
