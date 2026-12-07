//! Device pairing and local browser sessions (01 §15.3, 07 §2.3).
//!
//! * [`PairingCodes`]: short-lived 6-digit codes created by an admin (`auth.pairing.start`,
//!   `lux-engine pair`, or the launch link of `lux-engine studio`). A new device exchanges
//!   one for a token with `POST /api/v1/pair {code, device_name}`. Codes are single-use;
//!   every failed attempt counts against **every** outstanding code (a wrong guess cannot be
//!   attributed to one code), and a code is void after [`MAX_CODE_FAILURES`] failures, so a
//!   guesser has at most that many tries per code (≤ 5 in 10⁶). The per-IP lockout of
//!   [`crate::auth::AuthLimiter`] (10 failures / 10 min) applies on top.
//! * [`LocalPairing`]: a browser on the engine's own machine, running as the same OS user,
//!   loading the Studio the engine serves, gets a session token without any code
//!   (`POST /api/v1/pair/local`). The checks, all required, are in
//!   [`crate::rest`]: loopback peer, loopback `Host`, an `Origin` equal to the engine's own
//!   origin (so no other web page can ask), `Sec-Fetch-Site: same-origin` when sent, and the
//!   peer socket owned by the engine's user ([`peer_is_same_user`]; Linux reads the socket
//!   table, other platforms cannot tell and refuse). A process of the same user can already
//!   read the owner token from the runtime file (01 §2.3), so this grants nothing new to
//!   it, and nobody else qualifies.

use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use compact_str::CompactString;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;

/// Failed redemptions after which an outstanding code is void.
pub const MAX_CODE_FAILURES: u32 = 5;
/// At most this many codes are outstanding; the oldest is dropped for a new one.
pub const MAX_OUTSTANDING_CODES: usize = 16;
/// Default code lifetime (01 §15.3 `ttl_s: 120`).
pub const DEFAULT_CODE_TTL: Duration = Duration::from_secs(120);
/// Longest allowed code lifetime.
pub const MAX_CODE_TTL: Duration = Duration::from_secs(3600);
/// Shortest allowed code lifetime.
pub const MIN_CODE_TTL: Duration = Duration::from_secs(10);

/// Who may get a local browser session (`POST /api/v1/pair/local`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalPairing {
    /// A same-origin browser page on this machine whose socket belongs to the engine's OS
    /// user (default). Needs the platform check ([`same_user_check_available`]).
    #[default]
    SameUser,
    /// Never: every browser pairs with a code.
    Off,
}

impl LocalPairing {
    /// `true` if local sessions can be granted on this platform with this policy.
    #[must_use]
    pub fn available(self) -> bool {
        self == Self::SameUser && same_user_check_available()
    }
}

/// A pairing code that was handed out.
#[derive(Clone, PartialEq, Eq)]
pub struct IssuedCode {
    /// The 6 digits.
    pub code: String,
    /// Role the redeemed token gets.
    pub role: CompactString,
    /// Lifetime.
    pub ttl: Duration,
}

impl std::fmt::Debug for IssuedCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IssuedCode")
            .field("code", &"<redacted>")
            .field("role", &self.role)
            .field("ttl", &self.ttl)
            .finish()
    }
}

/// What a redeemed code grants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Redeemed {
    /// Role.
    pub role: CompactString,
    /// Name given when the code was created (`"iPad FOH"`), may be empty.
    pub name: String,
}

/// Pairing failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PairingError {
    /// Wrong, used, void or expired code.
    #[error("the pairing code was not accepted")]
    Rejected,
    /// The OS random source failed.
    #[error("the OS random source failed")]
    Random,
}

struct Pending {
    code: [u8; 6],
    role: CompactString,
    name: String,
    expires: Instant,
    failures: u32,
}

/// Outstanding pairing codes.
#[derive(Default)]
pub struct PairingCodes {
    pending: Mutex<Vec<Pending>>,
}

impl std::fmt::Debug for PairingCodes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingCodes")
            .field("outstanding", &self.lock().len())
            .finish()
    }
}

/// Six uniformly random decimal digits (rejection sampling, no modulo bias).
fn random_code() -> Result<[u8; 6], PairingError> {
    loop {
        let mut b = [0u8; 4];
        getrandom::fill(&mut b).map_err(|_| PairingError::Random)?;
        let n = u32::from_le_bytes(b);
        // 4_294_000_000 is the largest multiple of 10^6 below 2^32.
        if n < 4_294_000_000 {
            let mut v = n % 1_000_000;
            let mut out = [b'0'; 6];
            for d in out.iter_mut().rev() {
                // `v % 10` < 10, so the cast cannot truncate.
                #[allow(clippy::cast_possible_truncation)]
                let digit = (v % 10) as u8;
                *d = b'0' + digit;
                v /= 10;
            }
            return Ok(out);
        }
    }
}

impl PairingCodes {
    /// No codes.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Pending>> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Creates a code for `role` valid for `ttl` (clamped to 10 s … 1 h).
    ///
    /// # Errors
    /// [`PairingError::Random`].
    pub fn start(
        &self,
        role: &str,
        name: &str,
        ttl: Duration,
        now: Instant,
    ) -> Result<IssuedCode, PairingError> {
        let ttl = ttl.clamp(MIN_CODE_TTL, MAX_CODE_TTL);
        let mut pending = self.lock();
        pending.retain(|p| p.expires > now);
        let code = loop {
            let c = random_code()?;
            // Two live codes never share digits (redeem must be unambiguous).
            if !pending.iter().any(|p| p.code == c) {
                break c;
            }
        };
        if pending.len() >= MAX_OUTSTANDING_CODES {
            pending.remove(0);
        }
        pending.push(Pending {
            code,
            role: role.into(),
            name: name.to_owned(),
            expires: now + ttl,
            failures: 0,
        });
        Ok(IssuedCode {
            code: String::from_utf8_lossy(&code).into_owned(),
            role: role.into(),
            ttl,
        })
    }

    /// Redeems `code` (single use).
    ///
    /// # Errors
    /// [`PairingError::Rejected`]; a failure counts against every outstanding code.
    pub fn redeem(&self, code: &str, now: Instant) -> Result<Redeemed, PairingError> {
        let mut pending = self.lock();
        pending.retain(|p| p.expires > now && p.failures < MAX_CODE_FAILURES);
        let given = code.trim().as_bytes();
        let well_formed = given.len() == 6 && given.iter().all(u8::is_ascii_digit);
        let mut hit = None;
        if well_formed {
            // Compare against every code without early exit.
            for (i, p) in pending.iter().enumerate() {
                let eq: bool = p.code.ct_eq(given).into();
                if eq && hit.is_none() {
                    hit = Some(i);
                }
            }
        }
        if let Some(i) = hit {
            let p = pending.remove(i);
            return Ok(Redeemed {
                role: p.role,
                name: p.name,
            });
        }
        for p in pending.iter_mut() {
            p.failures += 1;
        }
        pending.retain(|p| p.failures < MAX_CODE_FAILURES);
        Err(PairingError::Rejected)
    }

    /// Outstanding (unexpired, not void) codes.
    #[must_use]
    pub fn outstanding(&self, now: Instant) -> usize {
        self.lock()
            .iter()
            .filter(|p| p.expires > now && p.failures < MAX_CODE_FAILURES)
            .count()
    }
}

/// `true` where [`peer_is_same_user`] can answer.
#[must_use]
pub const fn same_user_check_available() -> bool {
    cfg!(target_os = "linux")
}

/// `Some(true)` if the TCP connection from `peer` to our listening port `server_port` (both
/// on this machine) belongs to the engine's effective user; `Some(false)` if it belongs to
/// another user or cannot be found; `None` where the platform cannot tell.
#[must_use]
pub fn peer_is_same_user(peer: SocketAddr, server_port: u16) -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `geteuid` has no preconditions and cannot fail.
        let me = unsafe { libc::geteuid() };
        Some(linux::socket_owner(peer, server_port).is_some_and(|uid| uid == me))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (peer, server_port);
        None
    }
}

/// `true` if `ip` is a loopback address (including IPv4-mapped IPv6 loopback).
#[must_use]
pub fn is_loopback(ip: IpAddr) -> bool {
    ip.to_canonical().is_loopback()
}

#[cfg(any(target_os = "linux", test))]
mod linux {
    //! The owner of a local TCP socket from `/proc/net/tcp{,6}`.

    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

    /// Parses `ADDR:PORT` as printed by `/proc/net/tcp` (IPv4: 8 hex digits of the address
    /// as a native-endian `u32`) or `/proc/net/tcp6` (32 hex digits: four such words).
    pub(super) fn parse_endpoint(s: &str) -> Option<SocketAddr> {
        let (addr, port) = s.split_once(':')?;
        let port = u16::from_str_radix(port, 16).ok()?;
        let word = |h: &str| u32::from_str_radix(h, 16).ok().map(u32::to_ne_bytes);
        let ip = match addr.len() {
            8 => IpAddr::V4(Ipv4Addr::from(word(addr)?)),
            32 => {
                let mut b = [0u8; 16];
                for (i, chunk) in b.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    chunk.copy_from_slice(&word(addr.get(i * 8..i * 8 + 8)?)?);
                }
                IpAddr::V6(Ipv6Addr::from(b))
            }
            _ => return None,
        };
        Some(SocketAddr::new(ip.to_canonical(), port))
    }

    /// The uid of the socket whose local end is `peer` and whose remote port is
    /// `server_port`, from the text of `/proc/net/tcp`-style tables. `None` if there is no
    /// such socket or the candidates disagree.
    pub(super) fn owner_in<'a>(
        tables: impl IntoIterator<Item = &'a str>,
        peer: SocketAddr,
        server_port: u16,
    ) -> Option<u32> {
        let peer = SocketAddr::new(peer.ip().to_canonical(), peer.port());
        let mut owner: Option<u32> = None;
        for table in tables {
            for line in table.lines().skip(1) {
                let mut cols = line.split_whitespace();
                let (Some(_sl), Some(local), Some(remote)) =
                    (cols.next(), cols.next(), cols.next())
                else {
                    continue;
                };
                let (Some(local), Some(remote)) = (parse_endpoint(local), parse_endpoint(remote))
                else {
                    continue;
                };
                if local != peer || remote.port() != server_port {
                    continue;
                }
                // st, tx:rx queue, tr:when, retrnsmt, then uid.
                let uid = cols.nth(4).and_then(|u| u.parse::<u32>().ok())?;
                match owner {
                    Some(o) if o != uid => return None,
                    _ => owner = Some(uid),
                }
            }
        }
        owner
    }

    #[cfg(target_os = "linux")]
    pub(super) fn socket_owner(peer: SocketAddr, server_port: u16) -> Option<u32> {
        let v4 = std::fs::read_to_string("/proc/net/tcp").unwrap_or_default();
        let v6 = std::fs::read_to_string("/proc/net/tcp6").unwrap_or_default();
        owner_in([v4.as_str(), v6.as_str()], peer, server_port)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn codes_are_six_digits_single_use_and_expire() {
        let codes = PairingCodes::new();
        let t0 = Instant::now();
        let c = codes
            .start("operator", "iPad", Duration::from_secs(60), t0)
            .unwrap();
        assert_eq!(c.code.len(), 6);
        assert!(c.code.bytes().all(|b| b.is_ascii_digit()));
        assert!(!format!("{c:?}").contains(&c.code), "redacted in Debug");
        let r = codes.redeem(&c.code, t0).unwrap();
        assert_eq!(r.role, "operator");
        assert_eq!(r.name, "iPad");
        assert_eq!(
            codes.redeem(&c.code, t0),
            Err(PairingError::Rejected),
            "single use"
        );
        let c = codes
            .start("viewer", "", Duration::from_secs(1), t0)
            .unwrap();
        assert_eq!(c.ttl, MIN_CODE_TTL, "clamped");
        assert_eq!(
            codes.redeem(&c.code, t0 + Duration::from_secs(11)),
            Err(PairingError::Rejected),
            "expired"
        );
        assert_eq!(codes.outstanding(t0), 0);
    }

    #[test]
    fn failures_void_every_outstanding_code() {
        let codes = PairingCodes::new();
        let t0 = Instant::now();
        let a = codes.start("viewer", "a", DEFAULT_CODE_TTL, t0).unwrap();
        let b = codes.start("viewer", "b", DEFAULT_CODE_TTL, t0).unwrap();
        let wrong = (0..1_000_000)
            .map(|n| format!("{n:06}"))
            .find(|w| *w != a.code && *w != b.code)
            .unwrap();
        for _ in 0..MAX_CODE_FAILURES - 1 {
            assert!(codes.redeem(&wrong, t0).is_err());
        }
        assert_eq!(codes.outstanding(t0), 2);
        assert!(codes.redeem("12x456", t0).is_err(), "malformed counts too");
        assert_eq!(codes.outstanding(t0), 0);
        assert!(codes.redeem(&a.code, t0).is_err());
        // Fresh codes are unaffected by old failures.
        let c = codes.start("viewer", "c", DEFAULT_CODE_TTL, t0).unwrap();
        assert!(codes.redeem(&format!(" {} ", c.code), t0).is_ok());
    }

    #[test]
    fn outstanding_codes_are_bounded() {
        let codes = PairingCodes::new();
        let t0 = Instant::now();
        let first = codes.start("viewer", "0", DEFAULT_CODE_TTL, t0).unwrap();
        for i in 0..MAX_OUTSTANDING_CODES {
            codes
                .start("viewer", &i.to_string(), DEFAULT_CODE_TTL, t0)
                .unwrap();
        }
        assert_eq!(codes.outstanding(t0), MAX_OUTSTANDING_CODES);
        assert!(codes.redeem(&first.code, t0).is_err(), "oldest dropped");
    }

    #[test]
    fn proc_net_tcp_tables_parse() {
        let v4 = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:1E14 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 1 1 0000000000000000 100 0 0 10 0\n\
   1: 0100007F:C350 0100007F:1E14 01 00000000:00000000 00:00000000 00000000  1001        0 2 1 0000000000000000 20 4 30 10 -1\n";
        let v6 = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0000000000000000FFFF00000100007F:C351 0000000000000000FFFF00000100007F:1E14 01 00000000:00000000 00:00000000 00000000  1002        0 3 1 0000000000000000 20 4 30 10 -1\n\
   1: 00000000000000000000000001000000:C352 00000000000000000000000001000000:1E14 01 00000000:00000000 00:00000000 00000000  1003        0 4 1 0000000000000000 20 4 30 10 -1\n";
        let peer: SocketAddr = "127.0.0.1:50000".parse().unwrap();
        assert_eq!(linux::owner_in([v4, v6], peer, 0x1E14), Some(1001));
        assert_eq!(linux::owner_in([v4, v6], peer, 7701), None, "wrong port");
        let mapped: SocketAddr = "127.0.0.1:50001".parse().unwrap();
        assert_eq!(linux::owner_in([v4, v6], mapped, 0x1E14), Some(1002));
        let v6peer: SocketAddr = "[::1]:50002".parse().unwrap();
        assert_eq!(linux::owner_in([v4, v6], v6peer, 0x1E14), Some(1003));
        // Two candidates with different owners: refuse.
        let dup = format!("{v4}   2: 0100007F:C350 0100007F:1E14 01 0:0 0:0 0  1009 0 5\n");
        assert_eq!(linux::owner_in([dup.as_str()], peer, 0x1E14), None);
        assert!(linux::parse_endpoint("zz:1").is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_real_loopback_connection_is_ours() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (_server_side, peer) = l.accept().unwrap();
        assert_eq!(peer, c.local_addr().unwrap());
        assert_eq!(peer_is_same_user(peer, port), Some(true));
        // Unknown connection.
        let ghost: SocketAddr = "127.0.0.1:1".parse().unwrap();
        assert_eq!(peer_is_same_user(ghost, port), Some(false));
        assert!(LocalPairing::SameUser.available());
        assert!(!LocalPairing::Off.available());
    }

    #[test]
    fn loopback_detection() {
        assert!(is_loopback("127.0.0.1".parse().unwrap()));
        assert!(is_loopback("::1".parse().unwrap()));
        assert!(is_loopback("::ffff:127.0.0.1".parse().unwrap()));
        assert!(!is_loopback("192.168.1.2".parse().unwrap()));
    }
}
