//! Autosave journal (06 §19.2): `.autosave/journal-<snapshot_rev:020>.ndjson`, one header line,
//! then one line per applied envelope with a CRC-32C of the line's canonical bytes (with the
//! `crc` member omitted). A torn final line fails its CRC and replay stops there cleanly.
//!
//! # Line format
//!
//! Each line is the compact canonical JSON of a [`JournalLine`] (fields in declaration order,
//! no whitespace) with `crc` as the **last** member:
//!
//! ```text
//! {"rev":1235,"at":"2026-12-07T19:03:11.120Z","origin":{…},"undo":"record","label":"Set opacity","commands":[…],"crc":"8f3a2c10"}
//! ```
//!
//! The CRC covers exactly the bytes of the line with `,"crc":"…"` removed, so verification does
//! not depend on re-serializing the decoded value.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Read as _, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use lux_commands::{Command, Origin};
use lux_core::DocRev;
use serde::{Deserialize, Serialize};

use crate::canon::{self, Node};
use crate::fsutil;
use crate::layout;

/// Longest journal line accepted by the reader (a corrupt file must not exhaust memory).
pub const MAX_LINE_BYTES: usize = 64 * 1024 * 1024;

/// Journal header line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalHeader {
    /// `"luxgraph/journal@1.0.0"`.
    pub schema: String,
    /// Project id.
    pub project_id: lux_core::id::ProjectId,
    /// Snapshot rev this journal continues.
    pub base_rev: DocRev,
    /// App version.
    pub app: String,
    /// Pinned command schema, e.g. `"luxgraph/commands@1.0.0"`.
    pub command_schema: String,
}

impl JournalHeader {
    /// Header for this build's journal and command schema versions.
    #[must_use]
    pub fn new(project_id: lux_core::id::ProjectId, base_rev: DocRev, app: &str) -> Self {
        Self {
            schema: layout::tag_text(layout::kind::JOURNAL),
            project_id,
            base_rev,
            app: app.to_owned(),
            command_schema: layout::tag_text(layout::kind::COMMANDS),
        }
    }
}

/// How a journaled batch interacted with history (rebuilds the undo stack on recovery).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JournalUndoTag {
    /// Recorded entry.
    Record,
    /// Not recorded.
    Skip,
    /// Application of an undo.
    Undo,
    /// Application of a redo.
    Redo,
}

/// One journal line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JournalLine {
    /// Rev after the batch.
    pub rev: DocRev,
    /// RFC 3339 UTC timestamp.
    pub at: String,
    /// Origin.
    pub origin: Origin,
    /// Undo tag.
    pub undo: JournalUndoTag,
    /// Label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Commands as applied (server-filled ids), canonical JSON.
    pub commands: Vec<Command>,
    /// CRC-32C (lowercase 8-digit hex) of the canonical line without this member.
    #[serde(default)]
    pub crc: String,
}

/// Journal read failure; replay stops at the failing line.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum JournalError {
    /// Torn / corrupt line (`W0840`).
    #[error("journal line {line} failed its CRC")]
    Crc {
        /// 1-based line number.
        line: u32,
    },
    /// Unparseable line.
    #[error("journal line {line}: {msg}")]
    Parse {
        /// 1-based line number.
        line: u32,
        /// Message.
        msg: String,
    },
    /// I/O.
    #[error("journal I/O at {path}: {source}")]
    Io {
        /// Path.
        path: PathBuf,
        /// Cause.
        #[source]
        source: std::io::Error,
    },
}

impl JournalError {
    /// 1-based line number of a line error (`None` for I/O).
    #[must_use]
    pub fn line(&self) -> Option<u32> {
        match self {
            Self::Crc { line } | Self::Parse { line, .. } => Some(*line),
            Self::Io { .. } => None,
        }
    }
}

/// CRC-32C rendered as the journal's lowercase 8-digit hex.
#[must_use]
pub fn crc_hex(bytes: &[u8]) -> String {
    format!("{:08x}", crc32c::crc32c(bytes))
}

/// Length of the `,"crc":"xxxxxxxx"}` suffix.
const CRC_SUFFIX_LEN: usize = 18;

impl JournalLine {
    /// Encode as one canonical NDJSON line (with `crc` filled, trailing `\n`).
    ///
    /// # Errors
    /// [`JournalError::Parse`] (line 0) if serialization fails (non-finite float, …).
    pub fn encode(&self) -> Result<Vec<u8>, JournalError> {
        let err = |e: canon::CanonError| JournalError::Parse {
            line: 0,
            msg: e.to_string(),
        };
        let mut node = canon::to_node(self).map_err(err)?;
        node.remove_member("crc");
        let body = canon::node_to_line(&node).map_err(err)?;
        node.push_member("crc", Node::Str(crc_hex(&body)));
        let mut line = canon::node_to_line(&node).map_err(err)?;
        line.push(b'\n');
        Ok(line)
    }

    /// Decode and CRC-check line `line_no` (with or without its trailing newline).
    ///
    /// # Errors
    /// [`JournalError::Crc`] / [`JournalError::Parse`].
    pub fn decode(line: &[u8], line_no: u32) -> Result<Self, JournalError> {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        // `…,"crc":"xxxxxxxx"}`
        let n = line.len();
        let well_formed = n > CRC_SUFFIX_LEN
            && line.ends_with(b"\"}")
            && line[n - CRC_SUFFIX_LEN..].starts_with(b",\"crc\":\"");
        if !well_formed {
            return Err(JournalError::Crc { line: line_no });
        }
        let crc_text = &line[n - 10..n - 2];
        let mut body = line[..n - CRC_SUFFIX_LEN].to_vec();
        body.push(b'}');
        if crc_hex(&body).as_bytes() != crc_text {
            return Err(JournalError::Crc { line: line_no });
        }
        serde_json::from_slice(line).map_err(|e| JournalError::Parse {
            line: line_no,
            msg: e.to_string(),
        })
    }
}

/// Append-only journal writer with the `autosave.journal_fsync_ms` policy (default 1000 ms).
#[derive(Debug)]
pub struct JournalWriter {
    path: PathBuf,
    out: BufWriter<File>,
    last_sync: Instant,
    fsync_every_ms: u32,
    dirty: bool,
    lines: u32,
    last_rev: Option<DocRev>,
}

impl JournalWriter {
    /// Create a journal with its header (truncating an existing file of the same name), and
    /// fsync it and its directory.
    ///
    /// # Errors
    /// [`JournalError::Io`].
    pub fn create(
        path: &Path,
        header: &JournalHeader,
        fsync_every_ms: u32,
    ) -> Result<Self, JournalError> {
        let io = |source| JournalError::Io {
            path: path.to_owned(),
            source,
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)
            .map_err(io)?;
        let mut out = BufWriter::new(file);
        let mut head = canon::to_canonical_line(header).map_err(|e| JournalError::Parse {
            line: 1,
            msg: e.to_string(),
        })?;
        head.push(b'\n');
        out.write_all(&head).map_err(io)?;
        out.flush().map_err(io)?;
        out.get_ref().sync_all().map_err(io)?;
        if let Some(dir) = path.parent() {
            fsutil::sync_dir(dir).map_err(io)?;
        }
        Ok(Self {
            path: path.to_owned(),
            out,
            last_sync: Instant::now(),
            fsync_every_ms,
            dirty: false,
            lines: 0,
            last_rev: None,
        })
    }

    /// Append a line; fsyncs if the policy interval elapsed.
    ///
    /// # Errors
    /// [`JournalError::Io`]; [`JournalError::Parse`] if the line cannot be encoded.
    pub fn append(&mut self, line: &JournalLine, now: Instant) -> Result<(), JournalError> {
        let bytes = line.encode()?;
        self.out
            .write_all(&bytes)
            .map_err(|source| JournalError::Io {
                path: self.path.clone(),
                source,
            })?;
        self.dirty = true;
        self.lines = self.lines.saturating_add(1);
        self.last_rev = Some(line.rev);
        self.sync_if_due(now)
    }

    /// Fsyncs if dirty and the policy interval has elapsed since the last sync.
    ///
    /// # Errors
    /// [`JournalError::Io`].
    pub fn sync_if_due(&mut self, now: Instant) -> Result<(), JournalError> {
        if self.dirty
            && now.saturating_duration_since(self.last_sync)
                >= Duration::from_millis(u64::from(self.fsync_every_ms))
        {
            self.sync()?;
            self.last_sync = now;
        }
        Ok(())
    }

    /// When the next policy fsync is due (`None` if nothing is pending).
    #[must_use]
    pub fn next_sync_due(&self) -> Option<Instant> {
        self.dirty
            .then(|| self.last_sync + Duration::from_millis(u64::from(self.fsync_every_ms)))
    }

    /// Hands buffered lines to the operating system without an fsync, so they survive a
    /// process crash (`kill -9`); power loss is still covered only by the fsync policy.
    ///
    /// # Errors
    /// [`JournalError::Io`].
    pub fn flush(&mut self) -> Result<(), JournalError> {
        self.out.flush().map_err(|source| JournalError::Io {
            path: self.path.clone(),
            source,
        })
    }

    /// Flush and fsync now.
    ///
    /// # Errors
    /// [`JournalError::Io`].
    pub fn sync(&mut self) -> Result<(), JournalError> {
        let io = |source| JournalError::Io {
            path: self.path.clone(),
            source,
        };
        self.out.flush().map_err(io)?;
        self.out.get_ref().sync_data().map_err(io)?;
        self.dirty = false;
        self.last_sync = Instant::now();
        Ok(())
    }

    /// File path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Lines appended through this writer.
    #[must_use]
    pub fn lines(&self) -> u32 {
        self.lines
    }

    /// Rev of the last appended line.
    #[must_use]
    pub fn last_rev(&self) -> Option<DocRev> {
        self.last_rev
    }
}

/// Read every valid line of a journal; stops at the first bad line and reports it.
///
/// # Errors
/// [`JournalError::Io`] for an unreadable file; [`JournalError::Parse`] (line 1) for a missing
/// or corrupt header (bad body lines are returned in the tuple instead).
pub fn read_journal(
    path: &Path,
) -> Result<(JournalHeader, Vec<JournalLine>, Option<JournalError>), JournalError> {
    let io = |source| JournalError::Io {
        path: path.to_owned(),
        source,
    };
    let file = File::open(path).map_err(io)?;
    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    let read_line = |reader: &mut BufReader<File>, buf: &mut Vec<u8>| -> std::io::Result<usize> {
        buf.clear();
        let n = (&mut *reader)
            .take(MAX_LINE_BYTES as u64 + 1)
            .read_until(b'\n', buf)?;
        Ok(n)
    };
    if read_line(&mut reader, &mut buf).map_err(io)? == 0 || !buf.ends_with(b"\n") {
        return Err(JournalError::Parse {
            line: 1,
            msg: "missing or torn journal header".into(),
        });
    }
    let header: JournalHeader = serde_json::from_slice(&buf).map_err(|e| JournalError::Parse {
        line: 1,
        msg: e.to_string(),
    })?;
    let mut lines = Vec::new();
    let mut line_no: u32 = 1;
    loop {
        line_no = line_no.saturating_add(1);
        let n = read_line(&mut reader, &mut buf).map_err(io)?;
        if n == 0 {
            return Ok((header, lines, None));
        }
        if buf.len() > MAX_LINE_BYTES {
            return Ok((
                header,
                lines,
                Some(JournalError::Parse {
                    line: line_no,
                    msg: format!("line longer than {MAX_LINE_BYTES} bytes"),
                }),
            ));
        }
        if !buf.ends_with(b"\n") {
            // Torn tail: the write never completed.
            return Ok((header, lines, Some(JournalError::Crc { line: line_no })));
        }
        match JournalLine::decode(&buf, line_no) {
            Ok(l) => lines.push(l),
            Err(e) => return Ok((header, lines, Some(e))),
        }
    }
}

#[cfg(test)]
mod tests {
    use lux_commands::command::SetProperty;
    use lux_commands::path::DocPath;
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn crc32c_known_answer() {
        // RFC 3720 B.4 test vector: 32 bytes of zeros → 0x8a9136aa.
        assert_eq!(crc_hex(&[0u8; 32]), "8a9136aa");
    }

    fn line(rev: u64, value: serde_json::Value) -> JournalLine {
        JournalLine {
            rev: DocRev(rev),
            at: "2026-12-07T19:03:11.120Z".into(),
            origin: Origin::system(),
            undo: JournalUndoTag::Record,
            label: Some("Set name".into()),
            commands: vec![Command::Set(SetProperty {
                path: DocPath::parse("/project/name").unwrap(),
                value,
                expect: None,
            })],
            crc: String::new(),
        }
    }

    #[test]
    fn encode_decode_golden() {
        let l = line(1235, serde_json::json!("Show"));
        let bytes = l.encode().unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.starts_with(r#"{"rev":1235,"at":"2026-12-07T19:03:11.120Z","origin":{"#));
        assert!(text.ends_with("\"}\n"));
        assert_eq!(text.matches('\n').count(), 1);
        let back = JournalLine::decode(&bytes, 2).unwrap();
        assert_eq!(back.commands, l.commands);
        assert_eq!(back.rev, l.rev);
        assert_eq!(back.crc.len(), 8);
        // Re-encoding the decoded line is byte-identical.
        assert_eq!(back.encode().unwrap(), bytes);
        // Any flipped byte fails the CRC (or the frame check).
        for i in 0..bytes.len() - 1 {
            let mut bad = bytes.clone();
            bad[i] ^= 0x01;
            assert!(JournalLine::decode(&bad, 2).is_err(), "byte {i}");
        }
    }

    #[test]
    fn torn_tail_stops_replay_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal-00000000000000000010.ndjson");
        let header = JournalHeader::new(lux_core::Id::from_u128(1), DocRev(10), "0.1.0");
        let mut w = JournalWriter::create(&path, &header, 1000).unwrap();
        let t0 = Instant::now();
        for rev in 11..=13 {
            w.append(&line(rev, serde_json::json!(format!("n{rev}"))), t0)
                .unwrap();
        }
        assert!(w.next_sync_due().is_some());
        w.sync().unwrap();
        assert!(w.next_sync_due().is_none());
        drop(w);
        // Append half of a fourth line (crash mid-write).
        let full = line(14, serde_json::json!("n14")).encode().unwrap();
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(&full[..full.len() / 2]).unwrap();
        drop(f);
        let (h, lines, err) = read_journal(&path).unwrap();
        assert_eq!(h, header);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[2].rev, DocRev(13));
        assert_eq!(err.unwrap().line(), Some(5));
    }

    #[test]
    fn fsync_policy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j.ndjson");
        let header = JournalHeader::new(lux_core::Id::from_u128(1), DocRev(0), "0.1.0");
        let mut w = JournalWriter::create(&path, &header, 1000).unwrap();
        let t0 = Instant::now();
        w.append(&line(1, serde_json::json!("a")), t0).unwrap();
        // Within the interval the line is buffered, not yet synced.
        let due = w.next_sync_due().unwrap();
        w.sync_if_due(due - Duration::from_millis(1)).unwrap();
        assert!(w.next_sync_due().is_some());
        w.sync_if_due(due + Duration::from_millis(1)).unwrap();
        assert!(w.next_sync_due().is_none());
        assert_eq!(read_journal(&path).unwrap().1.len(), 1);
        assert_eq!(w.lines(), 1);
        assert_eq!(w.last_rev(), Some(DocRev(1)));
    }

    #[test]
    fn bad_header_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j.ndjson");
        std::fs::write(&path, b"{\"schema\":").unwrap();
        assert!(matches!(
            read_journal(&path),
            Err(JournalError::Parse { line: 1, .. })
        ));
    }

    proptest! {
        /// P-J (format part): any sequence of lines round-trips; truncation at any byte keeps
        /// exactly the complete lines before the cut.
        #[test]
        fn lines_round_trip_and_truncation(
            names in prop::collection::vec(".{0,20}", 1..8),
            cut in any::<prop::sample::Index>(),
        ) {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("j.ndjson");
            let header = JournalHeader::new(lux_core::Id::from_u128(9), DocRev(0), "0.1.0");
            let mut w = JournalWriter::create(&path, &header, 0).unwrap();
            let mut ends = Vec::new();
            let head_len = std::fs::metadata(&path).unwrap().len() as usize;
            let mut total = head_len;
            for (i, n) in names.iter().enumerate() {
                let l = line(i as u64 + 1, serde_json::json!(n));
                total += l.encode().unwrap().len();
                ends.push(total);
                w.append(&l, Instant::now()).unwrap();
            }
            w.sync().unwrap();
            drop(w);
            let bytes = std::fs::read(&path).unwrap();
            let (_, lines, err) = read_journal(&path).unwrap();
            prop_assert_eq!(lines.len(), names.len());
            prop_assert!(err.is_none());
            let at = head_len + cut.index(bytes.len() - head_len + 1);
            std::fs::write(&path, &bytes[..at]).unwrap();
            let (_, lines, _) = read_journal(&path).unwrap();
            let complete = ends.iter().filter(|e| **e <= at).count();
            prop_assert_eq!(lines.len(), complete);
        }
    }
}
