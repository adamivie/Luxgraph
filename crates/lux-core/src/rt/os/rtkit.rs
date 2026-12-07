//! A minimal, blocking D-Bus client for rtkit (`org.freedesktop.RealtimeKit1`), the fallback
//! when `SCHED_FIFO` is denied on a desktop Linux (01 §3.2, Q7).
//!
//! Only what rtkit needs is implemented: `AUTH EXTERNAL` on the system bus Unix socket,
//! `Hello`, `Properties.Get` (`MaxRealtimePriority`, `RTTimeUSecMax`) and
//! `MakeThreadRealtime(tid, priority)`. Messages are little-endian D-Bus 1 marshalling.
//! Everything here runs at thread start, before the RT loop (it allocates and blocks).

use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::time::Duration;

const DEFAULT_SYSTEM_BUS: &str = "/var/run/dbus/system_bus_socket";
const RTKIT_NAME: &str = "org.freedesktop.RealtimeKit1";
const RTKIT_PATH: &str = "/org/freedesktop/RealtimeKit1";
const IO_TIMEOUT: Duration = Duration::from_secs(2);
/// Largest message accepted from the bus.
const MAX_MESSAGE: usize = 64 * 1024;

const MSG_METHOD_CALL: u8 = 1;
const MSG_METHOD_RETURN: u8 = 2;
const MSG_ERROR: u8 = 3;

const FIELD_PATH: u8 = 1;
const FIELD_INTERFACE: u8 = 2;
const FIELD_MEMBER: u8 = 3;
const FIELD_ERROR_NAME: u8 = 4;
const FIELD_REPLY_SERIAL: u8 = 5;
const FIELD_DESTINATION: u8 = 6;
const FIELD_SIGNATURE: u8 = 8;

/// A typed argument of an outgoing call.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Arg<'a> {
    /// `s`.
    Str(&'a str),
    /// `t`.
    U64(u64),
    /// `u`.
    U32(u32),
}

impl Arg<'_> {
    const fn sig(&self) -> char {
        match self {
            Self::Str(_) => 's',
            Self::U64(_) => 't',
            Self::U32(_) => 'u',
        }
    }
}

/// Little-endian D-Bus marshalling buffer.
#[derive(Default)]
struct Buf(Vec<u8>);

impl Buf {
    fn pad(&mut self, align: usize) {
        while !self.0.len().is_multiple_of(align) {
            self.0.push(0);
        }
    }

    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }

    fn u32(&mut self, v: u32) {
        self.pad(4);
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn u64(&mut self, v: u64) {
        self.pad(8);
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn str(&mut self, s: &str) {
        self.u32(u32::try_from(s.len()).unwrap_or(u32::MAX));
        self.0.extend_from_slice(s.as_bytes());
        self.0.push(0);
    }

    fn sig(&mut self, s: &str) {
        self.u8(u8::try_from(s.len()).unwrap_or(u8::MAX));
        self.0.extend_from_slice(s.as_bytes());
        self.0.push(0);
    }

    fn arg(&mut self, a: &Arg<'_>) {
        match a {
            Arg::Str(s) => self.str(s),
            Arg::U64(v) => self.u64(*v),
            Arg::U32(v) => self.u32(*v),
        }
    }
}

/// One outgoing method call.
pub(crate) struct Call<'a> {
    pub(crate) destination: &'a str,
    pub(crate) path: &'a str,
    pub(crate) interface: &'a str,
    pub(crate) member: &'a str,
    pub(crate) args: &'a [Arg<'a>],
}

/// Encodes `call` with `serial`.
pub(crate) fn encode_call(call: &Call<'_>, serial: u32) -> Vec<u8> {
    let mut body = Buf::default();
    let mut signature = String::new();
    for a in call.args {
        body.arg(a);
        signature.push(a.sig());
    }
    let mut m = Buf::default();
    m.u8(b'l');
    m.u8(MSG_METHOD_CALL);
    m.u8(0); // flags
    m.u8(1); // protocol version
    m.u32(u32::try_from(body.0.len()).unwrap_or(u32::MAX));
    m.u32(serial);
    // Header fields a(yv): length placeholder, then 8-aligned structs.
    let len_at = m.0.len();
    m.u32(0);
    let start = m.0.len();
    fn field(m: &mut Buf, code: u8, sig: &str, write: &dyn Fn(&mut Buf)) {
        m.pad(8);
        m.u8(code);
        m.sig(sig);
        write(m);
    }
    field(&mut m, FIELD_PATH, "o", &|m| m.str(call.path));
    field(&mut m, FIELD_INTERFACE, "s", &|m| m.str(call.interface));
    field(&mut m, FIELD_MEMBER, "s", &|m| m.str(call.member));
    field(&mut m, FIELD_DESTINATION, "s", &|m| m.str(call.destination));
    if !signature.is_empty() {
        field(&mut m, FIELD_SIGNATURE, "g", &|m| m.sig(&signature));
    }
    let fields_len = u32::try_from(m.0.len() - start).unwrap_or(u32::MAX);
    m.0[len_at..len_at + 4].copy_from_slice(&fields_len.to_le_bytes());
    m.pad(8);
    m.0.extend_from_slice(&body.0);
    m.0
}

/// A decoded incoming message (only what the client needs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Reply {
    pub(crate) kind: u8,
    pub(crate) reply_serial: Option<u32>,
    pub(crate) error_name: Option<String>,
    pub(crate) signature: String,
    pub(crate) body: Vec<u8>,
}

/// Little-endian reader with D-Bus alignment.
struct Rd<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Rd<'a> {
    fn align(&mut self, a: usize) -> Option<()> {
        let p = self.pos.next_multiple_of(a);
        (p <= self.b.len()).then(|| self.pos = p)
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.b.get(self.pos..self.pos.checked_add(n)?)?;
        self.pos += n;
        Some(s)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|s| s[0])
    }

    fn u32(&mut self) -> Option<u32> {
        self.align(4)?;
        self.take(4)
            .and_then(|s| s.try_into().ok())
            .map(u32::from_le_bytes)
    }

    fn i32(&mut self) -> Option<i32> {
        self.u32().map(|v| i32::from_le_bytes(v.to_le_bytes()))
    }

    fn i64(&mut self) -> Option<i64> {
        self.align(8)?;
        self.take(8)
            .and_then(|s| s.try_into().ok())
            .map(i64::from_le_bytes)
    }

    fn str(&mut self) -> Option<String> {
        let n = usize::try_from(self.u32()?).ok()?;
        let s = self.take(n)?;
        self.take(1)?;
        String::from_utf8(s.to_vec()).ok()
    }

    fn sig(&mut self) -> Option<String> {
        let n = usize::from(self.u8()?);
        let s = self.take(n)?;
        self.take(1)?;
        String::from_utf8(s.to_vec()).ok()
    }

    /// Skips one value of the single complete type `t` (basic types only).
    fn skip(&mut self, t: &str) -> Option<()> {
        match t {
            "y" => self.u8().map(drop),
            "b" | "u" | "i" => self.u32().map(drop),
            "t" | "x" => self.i64().map(drop),
            "s" | "o" => self.str().map(drop),
            "g" => self.sig().map(drop),
            _ => None,
        }
    }
}

/// Total length of the message at the start of `b`, once its fixed header is present.
pub(crate) fn message_len(b: &[u8]) -> Option<usize> {
    if b.len() < 16 || b[0] != b'l' {
        return None;
    }
    let body = usize::try_from(u32::from_le_bytes(b[4..8].try_into().ok()?)).ok()?;
    let fields = usize::try_from(u32::from_le_bytes(b[12..16].try_into().ok()?)).ok()?;
    Some((16 + fields).next_multiple_of(8) + body)
}

/// Decodes one complete message.
pub(crate) fn decode(b: &[u8]) -> Option<Reply> {
    let total = message_len(b)?;
    let b = b.get(..total)?;
    let mut r = Rd { b, pos: 0 };
    r.u8()?; // endianness, checked by message_len
    let kind = r.u8()?;
    r.u8()?; // flags
    r.u8()?; // version
    let body_len = usize::try_from(r.u32()?).ok()?;
    r.u32()?; // serial
    let fields_len = usize::try_from(r.u32()?).ok()?;
    let fields_end = r.pos + fields_len;
    let mut reply = Reply {
        kind,
        reply_serial: None,
        error_name: None,
        signature: String::new(),
        body: Vec::new(),
    };
    while r.pos < fields_end {
        r.align(8)?;
        let code = r.u8()?;
        let sig = r.sig()?;
        match (code, sig.as_str()) {
            (FIELD_REPLY_SERIAL, "u") => reply.reply_serial = Some(r.u32()?),
            (FIELD_ERROR_NAME, "s") => reply.error_name = Some(r.str()?),
            (FIELD_SIGNATURE, "g") => reply.signature = r.sig()?,
            (_, t) => r.skip(t)?,
        }
    }
    r.pos = fields_end;
    r.align(8)?;
    reply.body = r.take(body_len)?.to_vec();
    Some(reply)
}

impl Reply {
    /// The first argument as an integer, for bodies `v` holding `i`/`u`/`x`/`t`.
    pub(crate) fn variant_int(&self) -> Option<i64> {
        if self.signature != "v" {
            return None;
        }
        let mut r = Rd {
            b: &self.body,
            pos: 0,
        };
        match r.sig()?.as_str() {
            "i" => r.i32().map(i64::from),
            "u" => r.u32().map(i64::from),
            "x" | "t" => r.i64(),
            _ => None,
        }
    }

    /// The first argument as a string (for error bodies `s…`).
    pub(crate) fn first_str(&self) -> Option<String> {
        if !self.signature.starts_with('s') {
            return None;
        }
        Rd {
            b: &self.body,
            pos: 0,
        }
        .str()
    }
}

/// A connection to the system bus.
pub(crate) struct Bus {
    sock: UnixStream,
    serial: u32,
    inbuf: Vec<u8>,
}

fn system_bus_path() -> String {
    // `unix:path=/…[,guid=…]`; other transports fall back to the default socket.
    std::env::var("DBUS_SYSTEM_BUS_ADDRESS")
        .ok()
        .and_then(|a| {
            a.split(';').find_map(|t| {
                t.strip_prefix("unix:")?
                    .split(',')
                    .find_map(|kv| kv.strip_prefix("path="))
                    .map(str::to_owned)
            })
        })
        .unwrap_or_else(|| DEFAULT_SYSTEM_BUS.to_owned())
}

impl Bus {
    /// Connects, authenticates (`EXTERNAL`) and says `Hello`.
    pub(crate) fn system() -> Result<Self, String> {
        let path = system_bus_path();
        let sock = UnixStream::connect(&path).map_err(|e| format!("system bus {path}: {e}"))?;
        sock.set_read_timeout(Some(IO_TIMEOUT))
            .and_then(|()| sock.set_write_timeout(Some(IO_TIMEOUT)))
            .map_err(|e| e.to_string())?;
        let mut bus = Self {
            sock,
            serial: 0,
            inbuf: Vec::new(),
        };
        bus.auth()?;
        bus.call(&Call {
            destination: "org.freedesktop.DBus",
            path: "/org/freedesktop/DBus",
            interface: "org.freedesktop.DBus",
            member: "Hello",
            args: &[],
        })?;
        Ok(bus)
    }

    fn auth(&mut self) -> Result<(), String> {
        // SAFETY: `geteuid` has no preconditions.
        let uid = unsafe { libc::geteuid() };
        let hex: String = uid
            .to_string()
            .bytes()
            .map(|b| format!("{b:02x}"))
            .collect();
        let hello = format!("\0AUTH EXTERNAL {hex}\r\n");
        self.sock
            .write_all(hello.as_bytes())
            .map_err(|e| format!("auth: {e}"))?;
        let line = self.read_line()?;
        if !line.starts_with("OK ") {
            return Err(format!("auth rejected: {}", line.trim_end()));
        }
        self.sock
            .write_all(b"BEGIN\r\n")
            .map_err(|e| format!("auth: {e}"))
    }

    fn read_line(&mut self) -> Result<String, String> {
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        while !line.ends_with(b"\r\n") {
            if line.len() > 512 {
                return Err("auth: line too long".to_owned());
            }
            self.sock
                .read_exact(&mut byte)
                .map_err(|e| format!("auth: {e}"))?;
            line.push(byte[0]);
        }
        String::from_utf8(line).map_err(|_| "auth: not UTF-8".to_owned())
    }

    /// Sends `call` and waits for its reply (signals and other traffic are skipped).
    pub(crate) fn call(&mut self, call: &Call<'_>) -> Result<Reply, String> {
        self.serial = self.serial.wrapping_add(1).max(1);
        let serial = self.serial;
        self.sock
            .write_all(&encode_call(call, serial))
            .map_err(|e| format!("{}: {e}", call.member))?;
        loop {
            let msg = self.read_message()?;
            if msg.reply_serial != Some(serial) {
                continue;
            }
            return match msg.kind {
                MSG_METHOD_RETURN => Ok(msg),
                MSG_ERROR => Err(format!(
                    "{}: {}{}",
                    call.member,
                    msg.error_name.as_deref().unwrap_or("error"),
                    msg.first_str()
                        .map(|s| format!(" ({s})"))
                        .unwrap_or_default()
                )),
                _ => continue,
            };
        }
    }

    fn read_message(&mut self) -> Result<Reply, String> {
        let mut chunk = [0u8; 4096];
        loop {
            if let Some(n) = message_len(&self.inbuf) {
                if n > MAX_MESSAGE {
                    return Err("bus message too large".to_owned());
                }
                if self.inbuf.len() >= n {
                    let msg = decode(&self.inbuf).ok_or("malformed bus message")?;
                    self.inbuf.drain(..n);
                    return Ok(msg);
                }
            }
            let got = self.sock.read(&mut chunk).map_err(|e| e.to_string())?;
            if got == 0 {
                return Err("the bus closed the connection".to_owned());
            }
            self.inbuf.extend_from_slice(&chunk[..got]);
        }
    }

    /// Reads an integer property of rtkit.
    pub(crate) fn rtkit_property(&mut self, name: &str) -> Result<i64, String> {
        let reply = self.call(&Call {
            destination: RTKIT_NAME,
            path: RTKIT_PATH,
            interface: "org.freedesktop.DBus.Properties",
            member: "Get",
            args: &[Arg::Str(RTKIT_NAME), Arg::Str(name)],
        })?;
        reply
            .variant_int()
            .ok_or_else(|| format!("rtkit {name}: unexpected reply type {}", reply.signature))
    }

    /// Asks rtkit to make thread `tid` `SCHED_RR`/`SCHED_FIFO` at `priority`.
    pub(crate) fn make_thread_realtime(&mut self, tid: u64, priority: u32) -> Result<(), String> {
        self.call(&Call {
            destination: RTKIT_NAME,
            path: RTKIT_PATH,
            interface: RTKIT_NAME,
            member: "MakeThreadRealtime",
            args: &[Arg::U64(tid), Arg::U32(priority)],
        })
        .map(drop)
    }
}

/// Makes the calling thread real-time through rtkit at `wanted` priority, clamped to rtkit's
/// maximum while keeping the class order (`rank` 0 = highest class). Sets `RLIMIT_RTTIME` to
/// rtkit's limit first, as rtkit requires. Returns the priority obtained.
pub(crate) fn make_current_thread_realtime(wanted: i32, rank: i32) -> Result<i32, String> {
    let mut bus = Bus::system()?;
    let max_prio = bus.rtkit_property("MaxRealtimePriority")?;
    let rttime = bus.rtkit_property("RTTimeUSecMax")?;
    let limit = libc::rlimit {
        rlim_cur: libc::rlim_t::try_from(rttime).unwrap_or(200_000),
        rlim_max: libc::rlim_t::try_from(rttime).unwrap_or(200_000),
    };
    // SAFETY: `limit` is a valid pointer for the duration of the call.
    if unsafe { libc::setrlimit(libc::RLIMIT_RTTIME, &limit) } != 0 {
        return Err(format!(
            "RLIMIT_RTTIME {rttime} us: {}",
            std::io::Error::last_os_error()
        ));
    }
    let max = i32::try_from(max_prio).unwrap_or(1).max(1);
    let prio = wanted.min(max - rank).max(1);
    // SAFETY: `gettid` has no preconditions.
    let tid = unsafe { libc::gettid() };
    let tid = u64::try_from(tid).map_err(|_| "invalid tid".to_owned())?;
    bus.make_thread_realtime(tid, u32::try_from(prio).unwrap_or(1))?;
    Ok(prio)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// Builds a reply as a bus would (method return or error) for the decoder tests.
    fn reply(kind: u8, reply_serial: u32, error: Option<&str>, sig: &str, body: &[u8]) -> Vec<u8> {
        let mut m = Buf::default();
        m.u8(b'l');
        m.u8(kind);
        m.u8(1);
        m.u8(1);
        m.u32(u32::try_from(body.len()).unwrap());
        m.u32(77);
        let len_at = m.0.len();
        m.u32(0);
        let start = m.0.len();
        m.pad(8);
        m.u8(FIELD_REPLY_SERIAL);
        m.sig("u");
        m.u32(reply_serial);
        if let Some(e) = error {
            m.pad(8);
            m.u8(FIELD_ERROR_NAME);
            m.sig("s");
            m.str(e);
        }
        if !sig.is_empty() {
            m.pad(8);
            m.u8(FIELD_SIGNATURE);
            m.sig("g");
            m.sig(sig);
        }
        let n = u32::try_from(m.0.len() - start).unwrap();
        m.0[len_at..len_at + 4].copy_from_slice(&n.to_le_bytes());
        m.pad(8);
        m.0.extend_from_slice(body);
        m.0
    }

    #[test]
    fn method_call_layout() {
        let bytes = encode_call(
            &Call {
                destination: RTKIT_NAME,
                path: RTKIT_PATH,
                interface: RTKIT_NAME,
                member: "MakeThreadRealtime",
                args: &[Arg::U64(4242), Arg::U32(20)],
            },
            9,
        );
        assert_eq!(&bytes[..4], &[b'l', MSG_METHOD_CALL, 0, 1]);
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 12);
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 9);
        assert_eq!(message_len(&bytes), Some(bytes.len()));
        // The body (t then u) sits 8-aligned at the end.
        let body = &bytes[bytes.len() - 12..];
        assert_eq!(u64::from_le_bytes(body[..8].try_into().unwrap()), 4242);
        assert_eq!(u32::from_le_bytes(body[8..].try_into().unwrap()), 20);
        assert_eq!((bytes.len() - 12) % 8, 0);
        // Our own decoder reads the header back.
        let d = decode(&bytes).unwrap();
        assert_eq!(d.kind, MSG_METHOD_CALL);
        assert_eq!(d.signature, "tu");
        assert_eq!(d.body.len(), 12);
    }

    #[test]
    fn decodes_variant_int_replies_and_errors() {
        // `v` holding `i` = 20: sig "i", pad to 4, value.
        let body = [1, b'i', 0, 0, 20, 0, 0, 0];
        let bytes = reply(MSG_METHOD_RETURN, 3, None, "v", &body);
        assert_eq!(message_len(&bytes[..16]), Some(bytes.len()));
        let r = decode(&bytes).unwrap();
        assert_eq!((r.kind, r.reply_serial), (MSG_METHOD_RETURN, Some(3)));
        assert_eq!(r.variant_int(), Some(20));

        // `v` holding `x` = 200000.
        let mut body = vec![1, b'x', 0, 0, 0, 0, 0, 0];
        body.extend_from_slice(&200_000_i64.to_le_bytes());
        let r = decode(&reply(MSG_METHOD_RETURN, 4, None, "v", &body)).unwrap();
        assert_eq!(r.variant_int(), Some(200_000));

        // An error with a message string.
        let mut b = Buf::default();
        b.str("not permitted");
        let r = decode(&reply(
            MSG_ERROR,
            5,
            Some("org.freedesktop.DBus.Error.AccessDenied"),
            "s",
            &b.0,
        ))
        .unwrap();
        assert_eq!(r.kind, MSG_ERROR);
        assert_eq!(
            r.error_name.as_deref(),
            Some("org.freedesktop.DBus.Error.AccessDenied")
        );
        assert_eq!(r.first_str().as_deref(), Some("not permitted"));
    }

    #[test]
    fn truncated_or_foreign_input_is_rejected() {
        let bytes = reply(MSG_METHOD_RETURN, 1, None, "", &[]);
        assert!(decode(&bytes[..bytes.len() - 1]).is_none());
        assert!(message_len(&[b'B'; 16]).is_none());
        assert!(message_len(&[b'l'; 3]).is_none());
        for cut in 0..bytes.len() {
            let _ = decode(&bytes[..cut]);
        }
    }

    #[test]
    fn bus_address_parsing() {
        // Only checks the default; the env var is process-global and not touched in tests.
        if std::env::var_os("DBUS_SYSTEM_BUS_ADDRESS").is_none() {
            assert_eq!(system_bus_path(), DEFAULT_SYSTEM_BUS);
        }
    }
}
