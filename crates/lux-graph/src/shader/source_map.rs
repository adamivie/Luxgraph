//! Maps naga spans of the generated module text back to user coordinates (M1c-B1 §2 step 7).
//!
//! The text naga parses is `prefix ++ user ++ suffix`: the prelude and the generated header
//! before the user's source, the generated call wrapper after it. A span inside the user part
//! maps to a 1-based line and a 1-based **UTF-16** column (the editor's unit); a span inside
//! the generated parts is reported at line 1 with a note naming the prelude helper or the
//! wrapper (that can only happen through a misused helper or an internal error).

use lux_core::SourceSpan;

/// Where a naga span lies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Located {
    /// In the user's source.
    User(SourceSpan),
    /// Inside a generated prelude helper (named when found).
    Prelude(Option<String>),
    /// Inside the generated call wrapper.
    Generated,
}

/// Byte layout of one generated module text.
#[derive(Clone, Debug)]
pub struct SourceMap {
    prefix: String,
    user_len: usize,
    line_starts: Vec<usize>,
    user: String,
}

/// 1-based UTF-16 column of byte offset `byte` within `line`.
#[must_use]
pub fn utf16_col(line: &str, byte: usize) -> u32 {
    let mut b = byte.min(line.len());
    while b > 0 && !line.is_char_boundary(b) {
        b -= 1;
    }
    u32::try_from(line[..b].encode_utf16().count()).unwrap_or(u32::MAX - 1) + 1
}

/// UTF-16 length of `s`.
#[must_use]
pub fn utf16_len(s: &str) -> u32 {
    u32::try_from(s.encode_utf16().count()).unwrap_or(u32::MAX)
}

impl SourceMap {
    /// The map of a module text whose user part `user` follows `prefix`.
    #[must_use]
    pub fn new(prefix: &str, user: &str) -> Self {
        let mut line_starts = vec![0];
        line_starts.extend(user.match_indices('\n').map(|(i, _)| i + 1));
        Self {
            prefix: prefix.to_owned(),
            user_len: user.len(),
            line_starts,
            user: user.to_owned(),
        }
    }

    /// Byte length of the generated prefix.
    #[must_use]
    pub fn prefix_len(&self) -> usize {
        self.prefix.len()
    }

    /// Byte length of the user's source.
    #[must_use]
    pub fn user_len(&self) -> usize {
        self.user_len
    }

    /// Span of user bytes `[start, end)` (user-relative offsets).
    #[must_use]
    pub fn user_span(&self, start: usize, end: usize) -> SourceSpan {
        let start = start.min(self.user_len);
        let end = end.clamp(start, self.user_len);
        let li = match self.line_starts.binary_search(&start) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let ls = self.line_starts[li];
        let le = self
            .line_starts
            .get(li + 1)
            .map_or(self.user_len, |&n| n.saturating_sub(1));
        let line_text = &self.user[ls..le.max(ls)];
        let col = utf16_col(line_text, start - ls);
        let stop = end.min(le.max(start));
        let mut s = start;
        while s < self.user.len() && !self.user.is_char_boundary(s) {
            s += 1;
        }
        let mut e = stop.max(s);
        while e < self.user.len() && !self.user.is_char_boundary(e) {
            e += 1;
        }
        SourceSpan {
            line: u32::try_from(li + 1).unwrap_or(u32::MAX),
            col,
            len: utf16_len(self.user.get(s..e).unwrap_or("")),
        }
    }

    /// Locates module-text bytes `[start, end)`.
    #[must_use]
    pub fn locate(&self, start: usize, end: usize) -> Located {
        let p = self.prefix.len();
        if start < p {
            return Located::Prelude(enclosing_fn(&self.prefix, start));
        }
        if start - p > self.user_len {
            return Located::Generated;
        }
        Located::User(self.user_span(start - p, end.saturating_sub(p)))
    }

    /// Locates a naga span (`None` for an undefined span).
    #[must_use]
    pub fn locate_span(&self, span: naga::Span) -> Option<Located> {
        let r = span.to_range()?;
        Some(self.locate(r.start, r.end))
    }

    /// Applies the location of `span` to `diag`: a user span is attached; a generated one is
    /// reported at line 1 with a note.
    #[must_use]
    pub fn attach(&self, diag: lux_core::Diagnostic, span: naga::Span) -> lux_core::Diagnostic {
        match self.locate_span(span) {
            Some(Located::User(s)) => diag.with_span(s),
            Some(Located::Prelude(f)) => {
                let note = match f {
                    Some(f) => format!(" (inside prelude helper `{f}`)"),
                    None => " (inside the prelude)".to_owned(),
                };
                let msg = format!("{}{note}", diag.message);
                lux_core::Diagnostic {
                    message: msg,
                    ..diag
                }
                .with_span(SourceSpan {
                    line: 1,
                    col: 1,
                    len: 0,
                })
            }
            Some(Located::Generated) => {
                let msg = format!("{} (in the generated call wrapper)", diag.message);
                lux_core::Diagnostic {
                    message: msg,
                    ..diag
                }
                .with_span(SourceSpan {
                    line: 1,
                    col: 1,
                    len: 0,
                })
            }
            None => diag,
        }
    }
}

/// Name of the `fn` whose text encloses byte `at` of `text` (the last `fn NAME(` before it).
fn enclosing_fn(text: &str, at: usize) -> Option<String> {
    let mut at = at.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    let head = &text[..at];
    let i = head.rfind("\nfn ")?;
    let rest = &head[i + 4..];
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_'))?;
    Some(rest[..end].to_owned())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn lines_columns_and_utf16() {
        let user = "line one\n  x = é𝄞z;\nlast";
        let m = SourceMap::new("PRE\n", user);
        let p = m.prefix_len();
        // Line 1, col 1.
        assert_eq!(
            m.locate(p, p + 4),
            Located::User(SourceSpan {
                line: 1,
                col: 1,
                len: 4
            })
        );
        // `z` after a 2-byte é (1 unit) and a 4-byte 𝄞 (2 units): col 3 + 4 + 1 + 2 = 10.
        let z = user.find('z').unwrap();
        assert_eq!(
            m.locate(p + z, p + z + 1),
            Located::User(SourceSpan {
                line: 2,
                col: 10,
                len: 1
            })
        );
        // Last line.
        let l = user.find("last").unwrap();
        assert_eq!(
            m.locate(p + l, p + l + 4),
            Located::User(SourceSpan {
                line: 3,
                col: 1,
                len: 4
            })
        );
    }

    #[test]
    fn prelude_and_wrapper_spans() {
        let prefix = "struct S { a: f32 }\nfn lux_helper(x: f32) -> f32 {\n  return x;\n}\n";
        let m = SourceMap::new(prefix, "fn user() {}\n");
        let at = prefix.find("return").unwrap();
        assert_eq!(
            m.locate(at, at + 6),
            Located::Prelude(Some("lux_helper".to_owned()))
        );
        assert_eq!(
            m.locate(prefix.len() + 100, prefix.len() + 101),
            Located::Generated
        );
    }
}
