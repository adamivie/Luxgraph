//! UDP sending (04 §11): sockets per local interface; batch send with Linux `sendmmsg` and a
//! portable `send_to` fallback. Non-blocking sockets; the only syscalls allowed on the Output
//! thread's steady state.
//!
//! M0 socket set (04 §19 M0): static interface selection by IP; the Art-Net socket is bound to
//! `iface:6454` (falling back to an ephemeral port when 6454 is taken); sACN multicast and
//! unicast/DDP sockets use ephemeral ports.

use std::io::{self, IoSlice};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use socket2::{Domain, Protocol, SockAddr, Socket, Type};

/// One outgoing datagram (header and payload sent as one datagram via scatter/gather).
#[derive(Copy, Clone, Debug)]
pub struct Datagram<'a> {
    /// Destination.
    pub dest: SocketAddr,
    /// Header bytes.
    pub header: &'a [u8],
    /// Payload bytes.
    pub payload: &'a [u8],
}

impl Datagram<'_> {
    /// Total datagram length.
    #[must_use]
    pub fn len(&self) -> usize {
        self.header.len() + self.payload.len()
    }

    /// True if header and payload are empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Largest number of datagrams one [`UdpSender::send_batch`] call hands to the kernel; callers
/// pass longer slices in several calls (the return value says how many were taken).
pub const BATCH_MAX: usize = 64;

/// Requested send buffer size (04 §11.2: 4 MiB; the OS may cap it).
pub const DEFAULT_SEND_BUFFER: usize = 4 << 20;

/// Multicast options (sACN).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct MulticastOpts {
    /// IP TTL (04 §11.2 default 1).
    pub ttl: u32,
    /// Loop multicast back to local receivers (`tools/lux-recv` on the same host).
    pub loopback: bool,
}

impl Default for MulticastOpts {
    fn default() -> Self {
        Self {
            ttl: 1,
            loopback: true,
        }
    }
}

/// Socket configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SocketConfig {
    /// Local interface address (None = any).
    pub local: Option<IpAddr>,
    /// Local port (0 = ephemeral).
    pub port: u16,
    /// If binding `port` fails, fall back to an ephemeral port.
    pub port_fallback: bool,
    /// `SO_REUSEADDR` (shared Art-Net port with a local receiver).
    pub reuse_addr: bool,
    /// `SO_BROADCAST`.
    pub broadcast: bool,
    /// Multicast settings (sACN).
    pub multicast: Option<MulticastOpts>,
    /// Requested `SO_SNDBUF`.
    pub send_buffer: Option<usize>,
    /// IPv6 socket when `local` is `None` (otherwise the family of `local` decides).
    pub ipv6: bool,
}

impl SocketConfig {
    /// Ephemeral unicast/broadcast socket on `local`.
    #[must_use]
    pub fn ephemeral(local: Option<IpAddr>) -> Self {
        Self {
            local,
            port: 0,
            port_fallback: false,
            reuse_addr: false,
            broadcast: true,
            multicast: Some(MulticastOpts::default()),
            send_buffer: Some(DEFAULT_SEND_BUFFER),
            ipv6: local.is_some_and(|l| l.is_ipv6()),
        }
    }
}

/// A non-blocking UDP sender bound to one local interface.
#[derive(Debug)]
pub struct UdpSender {
    socket: Socket,
    ipv6: bool,
}

impl UdpSender {
    /// Binds an ephemeral port on `local` (None = any); enables broadcast and sets multicast
    /// TTL/interface for sACN.
    ///
    /// # Errors
    /// Socket creation/bind errors.
    pub fn bind(local: Option<IpAddr>) -> io::Result<Self> {
        Self::open(&SocketConfig::ephemeral(local))
    }

    /// Opens a socket per `cfg` (non-RT: Control/compile side or Output before steady state).
    ///
    /// # Errors
    /// Socket creation, option or bind errors (an option the OS rejects is an error only for
    /// bind-relevant options; buffer sizing is best effort).
    pub fn open(cfg: &SocketConfig) -> io::Result<Self> {
        let ipv6 = cfg.local.map_or(cfg.ipv6, |l| l.is_ipv6());
        let domain = if ipv6 { Domain::IPV6 } else { Domain::IPV4 };
        let socket = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
        if cfg.reuse_addr {
            socket.set_reuse_address(true)?;
        }
        if cfg.broadcast && !ipv6 {
            socket.set_broadcast(true)?;
        }
        if let Some(size) = cfg.send_buffer {
            // Best effort: the OS caps it (Linux: net.core.wmem_max).
            let _ = socket.set_send_buffer_size(size);
        }
        if let Some(m) = cfg.multicast
            && !ipv6
        {
            socket.set_multicast_ttl_v4(m.ttl)?;
            socket.set_multicast_loop_v4(m.loopback)?;
            if let Some(IpAddr::V4(l)) = cfg.local {
                socket.set_multicast_if_v4(&l)?;
            }
        }
        let any = if ipv6 {
            IpAddr::V6(Ipv6Addr::UNSPECIFIED)
        } else {
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        };
        let ip = cfg.local.unwrap_or(any);
        match socket.bind(&SockAddr::from(SocketAddr::new(ip, cfg.port))) {
            Ok(()) => {}
            Err(_) if cfg.port != 0 && cfg.port_fallback => {
                socket.bind(&SockAddr::from(SocketAddr::new(ip, 0)))?;
            }
            Err(e) => return Err(e),
        }
        socket.set_nonblocking(true)?;
        Ok(Self { socket, ipv6 })
    }

    /// Local address the socket is bound to.
    ///
    /// # Errors
    /// OS errors.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket
            .local_addr()?
            .as_socket()
            .ok_or_else(|| io::Error::other("not an IP socket"))
    }

    /// Actual `SO_SNDBUF` (after OS capping).
    ///
    /// # Errors
    /// OS errors.
    pub fn send_buffer_size(&self) -> io::Result<usize> {
        self.socket.send_buffer_size()
    }

    /// True if the socket is IPv6.
    #[must_use]
    pub fn is_ipv6(&self) -> bool {
        self.ipv6
    }

    /// Sends a batch; returns how many datagrams were handed to the kernel. At most
    /// [`BATCH_MAX`] are taken per call. `Ok(0)` for a non-empty batch means the socket would
    /// block (or is out of buffers): the caller drops and counts the rest. A hard error on
    /// the first datagram is returned as `Err`; an error later in the batch ends the batch
    /// early (the next call starting at that datagram reports it). RT-safe: no allocation
    /// (fixed-capacity stack arrays).
    ///
    /// # Errors
    /// Hard socket errors (counted by the caller).
    pub fn send_batch(&self, batch: &[Datagram<'_>]) -> io::Result<usize> {
        if batch.is_empty() {
            return Ok(0);
        }
        let batch = &batch[..batch.len().min(BATCH_MAX)];
        self.send_impl(batch)
    }

    #[cfg(target_os = "linux")]
    fn send_impl(&self, batch: &[Datagram<'_>]) -> io::Result<usize> {
        use std::os::fd::AsRawFd;

        // SAFETY: all-zero bytes are a valid value for these plain C structs.
        let mut addrs: [libc::sockaddr_storage; BATCH_MAX] = unsafe { std::mem::zeroed() };
        // SAFETY: as above.
        let mut iov: [libc::iovec; 2 * BATCH_MAX] = unsafe { std::mem::zeroed() };
        // SAFETY: as above.
        let mut msgs: [libc::mmsghdr; BATCH_MAX] = unsafe { std::mem::zeroed() };
        let n = batch.len();
        for (i, d) in batch.iter().enumerate() {
            let sa = SockAddr::from(d.dest);
            let len = sa.len();
            // SAFETY: `sa` holds `len` valid bytes of a sockaddr; `addrs[i]` is a
            // `sockaddr_storage`, large enough for any socket address.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    sa.as_ptr().cast::<u8>(),
                    std::ptr::from_mut(&mut addrs[i]).cast::<u8>(),
                    len as usize,
                );
            }
            iov[2 * i] = libc::iovec {
                iov_base: d.header.as_ptr().cast_mut().cast(),
                iov_len: d.header.len(),
            };
            iov[2 * i + 1] = libc::iovec {
                iov_base: d.payload.as_ptr().cast_mut().cast(),
                iov_len: d.payload.len(),
            };
            let hdr = &mut msgs[i].msg_hdr;
            hdr.msg_name = std::ptr::from_mut(&mut addrs[i]).cast();
            hdr.msg_namelen = len;
            hdr.msg_iov = std::ptr::from_mut(&mut iov[2 * i]);
            hdr.msg_iovlen = 2;
        }
        // SAFETY: `msgs[..n]` point into `addrs` and `iov`, which outlive the call; the iovecs
        // reference the caller's slices, which the kernel only reads. `n <= BATCH_MAX`.
        let r = unsafe {
            libc::sendmmsg(
                self.socket.as_raw_fd(),
                msgs.as_mut_ptr(),
                n as libc::c_uint,
                libc::MSG_DONTWAIT,
            )
        };
        if r >= 0 {
            return Ok(r as usize);
        }
        let e = io::Error::last_os_error();
        if is_would_block(&e) { Ok(0) } else { Err(e) }
    }

    #[cfg(not(target_os = "linux"))]
    fn send_impl(&self, batch: &[Datagram<'_>]) -> io::Result<usize> {
        for (i, d) in batch.iter().enumerate() {
            let bufs = [IoSlice::new(d.header), IoSlice::new(d.payload)];
            if let Err(e) = self.socket.send_to_vectored(&bufs, &SockAddr::from(d.dest)) {
                if is_would_block(&e) || i > 0 {
                    return Ok(i);
                }
                return Err(e);
            }
        }
        Ok(batch.len())
    }

    /// Sends one datagram (non-RT helpers and tests).
    ///
    /// # Errors
    /// Socket errors, including `WouldBlock`.
    pub fn send_one(&self, d: &Datagram<'_>) -> io::Result<usize> {
        let bufs = [IoSlice::new(d.header), IoSlice::new(d.payload)];
        self.socket.send_to_vectored(&bufs, &SockAddr::from(d.dest))
    }
}

/// True for "try again later" errors (`EAGAIN`/`EWOULDBLOCK`, `ENOBUFS`).
#[must_use]
pub fn is_would_block(e: &io::Error) -> bool {
    if e.kind() == io::ErrorKind::WouldBlock {
        return true;
    }
    #[cfg(unix)]
    {
        e.raw_os_error() == Some(libc::ENOBUFS)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// Directed broadcast address of the interface that owns `local` (or, without `local`, of the
/// interface whose subnet contains `dest`). `None` if unknown (non-Unix or no match).
#[must_use]
pub fn directed_broadcast(local: Option<IpAddr>, dest: IpAddr) -> Option<Ipv4Addr> {
    let want_local = match local {
        Some(IpAddr::V4(l)) => Some(l),
        Some(IpAddr::V6(_)) => return None,
        None => None,
    };
    let IpAddr::V4(dest) = dest else {
        return None;
    };
    ipv4_interfaces()
        .into_iter()
        .find(|(addr, mask)| match want_local {
            Some(l) => *addr == l,
            None => u32::from(*addr) & u32::from(*mask) == u32::from(dest) & u32::from(*mask),
        })
        .map(|(addr, mask)| Ipv4Addr::from(u32::from(addr) | !u32::from(mask)))
}

/// IPv4 `(address, netmask)` pairs of the host's interfaces (non-RT).
#[cfg(unix)]
#[must_use]
pub fn ipv4_interfaces() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    let mut out = Vec::new();
    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs writes a list head into `ifap`; it is freed below.
    if unsafe { libc::getifaddrs(&raw mut ifap) } != 0 {
        return out;
    }
    let mut cur = ifap;
    while !cur.is_null() {
        // SAFETY: `cur` is a node of the list returned by getifaddrs.
        let ifa = unsafe { &*cur };
        let v4 = |p: *mut libc::sockaddr| -> Option<Ipv4Addr> {
            if p.is_null() {
                return None;
            }
            // SAFETY: non-null sockaddr from getifaddrs; family checked before the cast.
            unsafe {
                if i32::from((*p).sa_family) != libc::AF_INET {
                    return None;
                }
                let sin = &*p.cast::<libc::sockaddr_in>();
                Some(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)))
            }
        };
        if let (Some(a), Some(m)) = (v4(ifa.ifa_addr), v4(ifa.ifa_netmask)) {
            out.push((a, m));
        }
        cur = ifa.ifa_next;
    }
    // SAFETY: `ifap` came from a successful getifaddrs.
    unsafe { libc::freeifaddrs(ifap) };
    out
}

/// IPv4 `(address, netmask)` pairs of the host's interfaces (unsupported here: empty).
#[cfg(not(unix))]
#[must_use]
pub fn ipv4_interfaces() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use std::net::UdpSocket;
    use std::time::Duration;

    use super::*;

    #[test]
    fn batch_send_loopback() {
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let dest = rx.local_addr().unwrap();
        let tx = UdpSender::bind(Some(IpAddr::V4(Ipv4Addr::LOCALHOST))).unwrap();
        let payloads: Vec<[u8; 4]> = (0..100u8).map(|i| [i, 1, 2, 3]).collect();
        let batch: Vec<Datagram<'_>> = payloads
            .iter()
            .map(|p| Datagram {
                dest,
                header: b"HD",
                payload: p,
            })
            .collect();
        let mut sent = 0;
        while sent < batch.len() {
            let n = tx.send_batch(&batch[sent..]).unwrap();
            assert!(n > 0 && n <= BATCH_MAX);
            sent += n;
        }
        let mut buf = [0u8; 64];
        for i in 0..100u8 {
            let (n, _) = rx.recv_from(&mut buf).unwrap();
            assert_eq!(&buf[..n], &[b'H', b'D', i, 1, 2, 3]);
        }
        assert_eq!(tx.send_batch(&[]).unwrap(), 0);
        assert!(tx.send_buffer_size().unwrap() > 0);
    }

    #[test]
    fn port_fallback() {
        let first = UdpSender::open(&SocketConfig {
            port: 0,
            ..SocketConfig::ephemeral(Some(IpAddr::V4(Ipv4Addr::LOCALHOST)))
        })
        .unwrap();
        let taken = first.local_addr().unwrap().port();
        let cfg = SocketConfig {
            port: taken,
            port_fallback: true,
            ..SocketConfig::ephemeral(Some(IpAddr::V4(Ipv4Addr::LOCALHOST)))
        };
        let second = UdpSender::open(&cfg).unwrap();
        assert_ne!(second.local_addr().unwrap().port(), taken);
        let strict = SocketConfig {
            port_fallback: false,
            ..cfg
        };
        assert!(UdpSender::open(&strict).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn loopback_broadcast() {
        // 127.0.0.1/8 → 127.255.255.255.
        let b = directed_broadcast(
            Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)),
        );
        assert_eq!(b, Some(Ipv4Addr::new(127, 255, 255, 255)));
        assert_eq!(
            directed_broadcast(None, IpAddr::V4(Ipv4Addr::new(127, 1, 2, 3))),
            Some(Ipv4Addr::new(127, 255, 255, 255))
        );
    }
}
