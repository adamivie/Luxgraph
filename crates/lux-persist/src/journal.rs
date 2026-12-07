//! Autosave journal (06 §19.2): `.autosave/journal-<snapshot_rev:020>.ndjson`, one header line,
//! then one line per applied envelope with a CRC-32C of the line's canonical bytes (with the
//! `crc` member omitted). A torn final line fails its CRC and replay stops there cleanly.

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::time::Instant;

use lux_commands::{Command, Origin};
use lux_core::DocRev;
use serde::{Deserialize, Serialize};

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

/// CRC-32C rendered as the journal's lowercase 8-digit hex.
#[must_use]
pub fn crc_hex(bytes: &[u8]) -> String {
    format!("{:08x}", crc32c::crc32c(bytes))
}

impl JournalLine {
    /// Encode as one canonical NDJSON line (with `crc` filled, trailing `\n`).
    ///
    /// # Errors
    /// [`JournalError::Parse`] if serialization fails.
    pub fn encode(&self) -> Result<Vec<u8>, JournalError> {
        unimplemented!("owner: persistence agent")
    }

    /// Decode and CRC-check line `line_no`.
    ///
    /// # Errors
    /// [`JournalError::Crc`] / [`JournalError::Parse`].
    pub fn decode(line: &[u8], line_no: u32) -> Result<Self, JournalError> {
        let _ = (line, line_no);
        unimplemented!("owner: persistence agent")
    }
}

/// Append-only journal writer with the `autosave.journal_fsync_ms` policy (default 1000 ms).
#[derive(Debug)]
pub struct JournalWriter {
    path: PathBuf,
    out: BufWriter<File>,
    last_sync: Instant,
    fsync_every_ms: u32,
}

impl JournalWriter {
    /// Create a journal with its header.
    ///
    /// # Errors
    /// [`JournalError::Io`].
    pub fn create(
        path: &Path,
        header: &JournalHeader,
        fsync_every_ms: u32,
    ) -> Result<Self, JournalError> {
        let _ = (path, header, fsync_every_ms);
        unimplemented!("owner: persistence agent")
    }

    /// Append a line; fsyncs if the policy interval elapsed.
    ///
    /// # Errors
    /// [`JournalError::Io`].
    pub fn append(&mut self, line: &JournalLine, now: Instant) -> Result<(), JournalError> {
        let _ = (
            line,
            now,
            &mut self.out,
            self.last_sync,
            self.fsync_every_ms,
        );
        unimplemented!("owner: persistence agent")
    }

    /// Flush and fsync now.
    ///
    /// # Errors
    /// [`JournalError::Io`].
    pub fn sync(&mut self) -> Result<(), JournalError> {
        unimplemented!("owner: persistence agent")
    }

    /// File path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Read every valid line of a journal; stops at the first bad line and reports it.
///
/// # Errors
/// [`JournalError::Io`] for an unreadable file (bad lines are returned in the tuple instead).
pub fn read_journal(
    path: &Path,
) -> Result<(JournalHeader, Vec<JournalLine>, Option<JournalError>), JournalError> {
    let _ = path;
    unimplemented!("owner: persistence agent")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32c_known_answer() {
        // RFC 3720 B.4 test vector: 32 bytes of zeros → 0x8a9136aa.
        assert_eq!(crc_hex(&[0u8; 32]), "8a9136aa");
    }
}
