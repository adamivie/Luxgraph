//! `lux-recv`: the M0 virtual receiver (errata E15). Binds Art-Net / sACN (multicast join) /
//! DDP, decodes with `lux_output::decode`, reassembles frames per the `layout_json` export, and
//! renders them to the terminal or to spatial PNGs.
//!
//! **Owner:** output agent (receiver).

use std::io::{self, Write as _};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use clap::{Parser, ValueEnum};
use lux_core::id::ControllerId;
use lux_output::decode::{DecodeError, Decoded, Protocol, decode};
use lux_output::encode::sacn;
use lux_recv::{AssembleError, Assembler, Filter, LayoutError, load_layout, render};

/// Protocol to listen for.
#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
enum Proto {
    /// Art-Net on UDP 6454.
    Artnet,
    /// sACN on UDP 5568 (joins multicast groups of the layout's universes).
    Sacn,
    /// DDP on UDP 4048.
    Ddp,
}

impl From<Proto> for Protocol {
    fn from(p: Proto) -> Self {
        match p {
            Proto::Artnet => Self::ArtNet,
            Proto::Sacn => Self::Sacn,
            Proto::Ddp => Self::Ddp,
        }
    }
}

/// Command line.
#[derive(Debug, Parser)]
#[command(name = "lux-recv", version, about = "LuxGraph virtual receiver")]
struct Cli {
    /// Protocols to listen for (comma-separated; default: every protocol in the layout).
    #[arg(long, value_enum, value_delimiter = ',')]
    protocol: Vec<Proto>,
    /// Local address to bind (sACN multicast groups are joined on this interface).
    #[arg(long, default_value = "0.0.0.0")]
    bind: IpAddr,
    /// `layout_json` file exported by the engine.
    #[arg(long)]
    layout: PathBuf,
    /// Only reassemble this controller (required when the layout has several DDP controllers).
    #[arg(long)]
    controller: Option<ControllerId>,
    /// Write a spatial PNG of each completed frame into this directory.
    #[arg(long)]
    png: Option<PathBuf>,
    /// PNG size in pixels (square).
    #[arg(long, default_value_t = 512)]
    size: u32,
    /// Print frames to the terminal (ANSI true colour).
    #[arg(long)]
    term: bool,
    /// Terminal width in characters.
    #[arg(long, default_value_t = 80)]
    cols: u16,
    /// Maximum terminal refresh rate (frames in between are still counted and written as PNG).
    #[arg(long, default_value_t = 20.0)]
    term_fps: f32,
    /// Stop after this many frames (0 = forever).
    #[arg(long, default_value_t = 0)]
    frames: u64,
}

/// Receiver error.
#[derive(Debug, thiserror::Error)]
enum RecvError {
    /// I/O.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// Layout file.
    #[error(transparent)]
    Layout(#[from] LayoutError),
    /// Layout cannot be reassembled.
    #[error(transparent)]
    Assemble(#[from] AssembleError),
    /// Socket setup for one protocol.
    #[error("{proto} socket on port {port}: {source}")]
    Socket {
        /// Protocol name.
        proto: &'static str,
        /// UDP port.
        port: u16,
        /// Cause.
        source: io::Error,
    },
}

/// Packet counters.
#[derive(Debug, Default)]
struct Stats {
    packets: u64,
    ignored: u64,
    malformed: u64,
}

/// Receive timeout so socket threads notice shutdown.
const POLL: Duration = Duration::from_millis(200);
/// Largest datagram we accept (DDP with a jumbo payload is still below this).
const MAX_DATAGRAM: usize = 9216;

fn open_socket(proto: Protocol, bind: IpAddr) -> io::Result<UdpSocket> {
    use socket2::{Domain, Socket, Type};
    let domain = if bind.is_ipv4() {
        Domain::IPV4
    } else {
        Domain::IPV6
    };
    let s = Socket::new(domain, Type::DGRAM, Some(socket2::Protocol::UDP))?;
    s.set_reuse_address(true)?;
    #[cfg(all(
        unix,
        not(any(target_os = "solaris", target_os = "illumos", target_os = "cygwin"))
    ))]
    s.set_reuse_port(true)?;
    // A larger buffer rides out terminal/PNG stalls; best effort.
    let _ = s.set_recv_buffer_size(4 << 20);
    // On Linux a socket bound to a unicast address does not receive multicast: bind sACN to the
    // wildcard and select the interface through the group membership instead.
    let local = match (proto, bind) {
        (Protocol::Sacn, IpAddr::V4(_)) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        _ => bind,
    };
    s.bind(&SocketAddr::new(local, proto.port()).into())?;
    s.set_read_timeout(Some(POLL))?;
    Ok(s.into())
}

fn multicast_iface(bind: IpAddr) -> Ipv4Addr {
    match bind {
        IpAddr::V4(v4) if !v4.is_unspecified() => v4,
        _ => Ipv4Addr::UNSPECIFIED,
    }
}

/// Receives datagrams of one protocol and forwards them to the main thread. sACN threads also
/// join the multicast group of every synchronization address they see.
fn socket_thread(
    proto: Protocol,
    sock: UdpSocket,
    iface: Ipv4Addr,
    tx: mpsc::SyncSender<(Protocol, Vec<u8>)>,
    stop: Arc<AtomicBool>,
) {
    let mut buf = vec![0u8; MAX_DATAGRAM];
    let mut joined_sync: Vec<u16> = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        match sock.recv_from(&mut buf) {
            Ok((n, _src)) => {
                let pkt = &buf[..n];
                if proto == Protocol::Sacn
                    && let Ok(Decoded::SacnData { sync_universe, .. }) = decode(proto, pkt)
                    && sync_universe != 0
                    && !joined_sync.contains(&sync_universe)
                {
                    joined_sync.push(sync_universe);
                    let group = sacn::multicast_addr(sync_universe);
                    if let Err(e) = sock.join_multicast_v4(&group, &iface) {
                        eprintln!("lux-recv: cannot join sACN sync group {group}: {e}");
                    }
                }
                if tx.send((proto, pkt.to_vec())).is_err() {
                    return;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                eprintln!("lux-recv: {} receive error: {e}", proto.name());
                thread::sleep(POLL);
            }
        }
    }
}

fn run(cli: &Cli) -> Result<(), RecvError> {
    let layout = load_layout(&cli.layout)?;
    let filter = Filter {
        controller: cli.controller,
        protocols: cli.protocol.iter().map(|&p| p.into()).collect(),
    };
    let mut asm = Assembler::new(&layout, &filter)?;
    for w in asm.warnings() {
        eprintln!("lux-recv: layout {w} (skipped)");
    }
    if let Some(dir) = &cli.png {
        std::fs::create_dir_all(dir)?;
    }

    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::sync_channel::<(Protocol, Vec<u8>)>(8192);
    let iface = multicast_iface(cli.bind);
    let mut threads = Vec::new();
    for proto in asm.protocols() {
        let sock = open_socket(proto, cli.bind).map_err(|source| RecvError::Socket {
            proto: proto.name(),
            port: proto.port(),
            source,
        })?;
        if proto == Protocol::Sacn {
            if cli.bind.is_ipv4() {
                for u in asm.universes(Protocol::Sacn) {
                    sock.join_multicast_v4(&sacn::multicast_addr(u), &iface)
                        .map_err(|source| RecvError::Socket {
                            proto: proto.name(),
                            port: proto.port(),
                            source,
                        })?;
                }
            } else {
                eprintln!("lux-recv: IPv6 sACN multicast is not supported; unicast only");
            }
        }
        eprintln!(
            "lux-recv: listening for {} on {}:{}",
            proto.name(),
            cli.bind,
            proto.port()
        );
        let (tx, stop) = (tx.clone(), Arc::clone(&stop));
        threads.push(thread::spawn(move || {
            socket_thread(proto, sock, iface, tx, stop);
        }));
    }
    drop(tx);

    let result = receive_loop(cli, &layout, &mut asm, &rx);
    stop.store(true, Ordering::Relaxed);
    drop(rx);
    for t in threads {
        let _ = t.join();
    }
    result
}

fn receive_loop(
    cli: &Cli,
    layout: &lux_stage::LayoutJson,
    asm: &mut Assembler,
    rx: &mpsc::Receiver<(Protocol, Vec<u8>)>,
) -> Result<(), RecvError> {
    let mut stats = Stats::default();
    let term_period = if cli.term_fps > 0.0 {
        Duration::from_secs_f32(1.0 / cli.term_fps)
    } else {
        Duration::ZERO
    };
    let mut last_term: Option<Instant> = None;
    let mut last_stats = Instant::now();
    let mut stdout = io::stdout().lock();
    if cli.term {
        write!(stdout, "\x1b[2J")?;
    }
    loop {
        let (proto, pkt) = match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(p) => p,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                print_stats(cli, asm, &stats, &mut last_stats, false);
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        };
        stats.packets += 1;
        let decoded = match decode(proto, &pkt) {
            Ok(d) => d,
            Err(DecodeError::Unsupported) => {
                stats.ignored += 1;
                continue;
            }
            Err(_) => {
                stats.malformed += 1;
                continue;
            }
        };
        if !asm.feed(&decoded) {
            print_stats(cli, asm, &stats, &mut last_stats, false);
            continue;
        }
        let n = asm.frames();
        if let Some(dir) = &cli.png {
            let path = dir.join(format!("frame_{n:06}.png"));
            render::write_png(&path, layout, asm.pixels(), cli.size)?;
        }
        if cli.term && last_term.is_none_or(|t| t.elapsed() >= term_period) {
            last_term = Some(Instant::now());
            let s = render::render_terminal(layout, asm.pixels(), cli.cols);
            writeln!(
                stdout,
                "{s}frame {n}  packets {}  ignored {}  malformed {}\x1b[K",
                stats.packets, stats.ignored, stats.malformed
            )?;
            stdout.flush()?;
        }
        if cli.frames > 0 && n >= cli.frames {
            print_stats(cli, asm, &stats, &mut last_stats, true);
            return Ok(());
        }
        print_stats(cli, asm, &stats, &mut last_stats, false);
    }
}

/// Logs counters to stderr every 5 s (and on exit) unless the terminal view shows them.
fn print_stats(cli: &Cli, asm: &Assembler, stats: &Stats, last: &mut Instant, force: bool) {
    if cli.term || (!force && last.elapsed() < Duration::from_secs(5)) {
        return;
    }
    *last = Instant::now();
    eprintln!(
        "lux-recv: frames {}  packets {}  ignored {}  malformed {}",
        asm.frames(),
        stats.packets,
        stats.ignored,
        stats.malformed
    );
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("lux-recv: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn cli_is_consistent() {
        Cli::command().debug_assert();
        let cli = Cli::try_parse_from([
            "lux-recv",
            "--layout",
            "l.json",
            "--protocol",
            "artnet,ddp",
            "--term",
        ])
        .unwrap();
        assert_eq!(cli.protocol, vec![Proto::Artnet, Proto::Ddp]);
        assert!(cli.term);
        assert_eq!(cli.cols, 80);
    }
}
