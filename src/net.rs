use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::bot::{Bot, Directive, Output, Phase};
use crate::config::Config;
use crate::connection::{ConnState, Connection};
use crate::packet::{self, CHUNKFLAG_VITAL};

pub const HANDSHAKE_DEADLINE_MS: u64 = 20_000;
pub const SUCCESS_INGAME_MS: u64 = 60_000;
pub const SUMMARY_INTERVAL_MS: u64 = 300_000;
pub const BACKOFF_MIN_SECS: u64 = 2;
pub const BACKOFF_MAX_SECS: u64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReconnectMode {
    #[default]
    None,
    SameAddr,
    RedirectPort(u16),
}

#[derive(Debug, Clone, Default)]
pub struct SessionResult {
    pub quit: bool,
    pub success: bool,
    pub reached_ingame: bool,
    pub reason: String,
    pub reconnect: ReconnectMode,
    pub duration_ms: u64,
    pub packets_sent: u64,
    pub packets_recv: u64,
    pub bytes_sent: u64,
    pub bytes_recv: u64,
    pub map: String,
    pub snapshot_tick: i32,
}

pub fn handshake_expired(now: u64, deadline: u64) -> bool {
    now >= deadline
}

pub fn next_backoff(current: u64, success: bool) -> u64 {
    if success {
        BACKOFF_MIN_SECS
    } else {
        current.saturating_mul(2).min(BACKOFF_MAX_SECS).max(BACKOFF_MIN_SECS)
    }
}

#[cfg(windows)]
mod platform {
    use std::sync::atomic::{AtomicBool, Ordering};

    static STOP: AtomicBool = AtomicBool::new(false);

    #[link(name = "winmm")]
    unsafe extern "system" {
        fn timeBeginPeriod(period: u32) -> u32;
        fn timeEndPeriod(period: u32) -> u32;
    }

    unsafe extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }

    unsafe extern "system" fn ctrl_handler(_ctrl_type: u32) -> i32 {
        STOP.store(true, Ordering::SeqCst);
        1
    }

    pub fn stop_requested() -> bool {
        STOP.load(Ordering::SeqCst)
    }

    pub fn init_signals() {
        unsafe {
            SetConsoleCtrlHandler(Some(ctrl_handler), 1);
        }
    }

    pub fn start_timer() {
        unsafe {
            timeBeginPeriod(1);
        }
    }

    pub fn stop_timer() {
        unsafe {
            timeEndPeriod(1);
        }
    }
}

#[cfg(unix)]
mod platform {
    use std::sync::atomic::{AtomicBool, Ordering};

    static STOP: AtomicBool = AtomicBool::new(false);

    unsafe extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
    }

    extern "C" fn on_signal(_sig: i32) {
        STOP.store(true, Ordering::SeqCst);
    }

    pub fn stop_requested() -> bool {
        STOP.load(Ordering::SeqCst)
    }

    pub fn init_signals() {
        unsafe {
            let handler = on_signal as extern "C" fn(i32) as usize;
            signal(2, handler);
            signal(15, handler);
        }
    }

    pub fn start_timer() {}

    pub fn stop_timer() {}
}

pub use platform::{init_signals, start_timer, stop_requested, stop_timer};

pub fn wait_or_stop(duration: Duration) -> bool {
    let deadline = Instant::now() + duration;
    loop {
        if stop_requested() {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        thread::sleep((deadline - now).min(Duration::from_millis(50)));
    }
}

#[derive(Default)]
struct Stats {
    packets_sent: u64,
    packets_recv: u64,
    bytes_sent: u64,
    bytes_recv: u64,
}

fn transmit(socket: &UdpSocket, packets: Vec<Vec<u8>>, stats: &mut Stats) {
    for raw in packets {
        if raw.len() >= 3 {
            verbose!(
                "TX flags={:#04x} ack={} chunks={} size={}",
                raw[0] >> 2,
                (((raw[0] & 0x03) as u16) << 8) | raw[1] as u16,
                raw[2],
                raw.len() - 3
            );
        }
        match socket.send(&raw) {
            Ok(n) => {
                stats.packets_sent += 1;
                stats.bytes_sent += n as u64;
            }
            Err(e) => verbose!("UDP send failed: {e}"),
        }
    }
}

fn connection_id(target: &str) -> [u8; 16] {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut ctx = md5::Context::new();
    ctx.consume(nanos.to_le_bytes());
    ctx.consume(std::process::id().to_le_bytes());
    ctx.consume(target.as_bytes());
    ctx.compute().0
}

#[allow(clippy::too_many_arguments)]
fn dispatch(
    out: Output,
    now: u64,
    socket: &UdpSocket,
    conn: &mut Connection,
    stats: &mut Stats,
    deadline: &mut u64,
    directive: &mut Option<Directive>,
) {
    for line in out.logs {
        info!("{line}");
    }
    if out.map_changed {
        *deadline = now + HANDSHAKE_DEADLINE_MS;
    }
    if out.directive.is_some() {
        *directive = out.directive;
    }
    for message in out.messages {
        let queued = if message.vital {
            conn.queue_vital(now, &message.data)
        } else {
            conn.queue_nonvital(now, &message.data)
        };
        transmit(socket, queued, stats);
        if message.flush {
            if let Some(raw) = conn.flush(now) {
                transmit(socket, vec![raw], stats);
            }
        }
    }
}

fn resolve(target: &str) -> Option<SocketAddr> {
    let mut addrs = target.to_socket_addrs().ok()?;
    let first = addrs.next()?;
    if first.is_ipv4() {
        return Some(first);
    }
    for addr in addrs {
        if addr.is_ipv4() {
            return Some(addr);
        }
    }
    Some(first)
}

fn hex_preview(data: &[u8]) -> String {
    let mut out = String::new();
    for (i, byte) in data.iter().take(64).enumerate() {
        if i > 0 && i % 8 == 0 {
            out.push(' ');
        }
        out.push_str(&format!("{byte:02x}"));
    }
    if data.len() > 64 {
        out.push_str("..");
    }
    out
}

fn nonempty<'a>(text: &'a str, fallback: &'a str) -> String {
    if text.is_empty() {
        fallback.to_string()
    } else {
        text.to_string()
    }
}

fn open_socket(target: &str) -> std::io::Result<UdpSocket> {
    let peer = resolve(target).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "Could not resolve server address")
    })?;
    let bind_addr = match peer {
        SocketAddr::V4(_) => "0.0.0.0:0",
        SocketAddr::V6(_) => "[::]:0",
    };
    let socket = UdpSocket::bind(bind_addr)?;
    socket.connect(peer)?;
    socket.set_nonblocking(true)?;
    Ok(socket)
}

pub fn run_session(
    target: &str,
    config: &Config,
    mut chat: Option<&mut crate::chat::Chat>,
    retry: &mut Option<UdpSocket>,
) -> SessionResult {
    let mut outcome = SessionResult::default();
    let socket = match retry.take().map_or_else(|| open_socket(target), Ok) {
        Ok(socket) => socket,
        Err(e) => {
            outcome.reason = format!("Could not open UDP socket to {target}: {e}");
            return outcome;
        }
    };
    let Ok(peer) = socket.peer_addr() else {
        outcome.reason = "UDP socket disconnected".into();
        return outcome;
    };
    if let Ok(local) = socket.local_addr() {
        verbose!("UDP {local} -> {peer}");
    }

    let start = Instant::now();
    let now_ms = || start.elapsed().as_millis() as u64;

    let mut conn = Connection::new();
    let mut bot = Bot::new(config, connection_id(target), 0);
    let mut stats = Stats::default();
    let mut buf = [0u8; 2048];
    let mut bot_started = false;
    let mut ever_ingame = false;
    let mut ingame_since: Option<u64> = None;
    let mut waiting = None;
    let mut success = false;
    let mut deadline = HANDSHAKE_DEADLINE_MS;
    let mut next_summary = SUMMARY_INTERVAL_MS;
    let end_reason: Option<String>;
    let mut reconnect = ReconnectMode::None;
    let mut directive: Option<Directive> = None;

    transmit(&socket, conn.connect(0), &mut stats);
    verbose!("Sent CONNECT to {target} ({peer})");

    'session: loop {
        if stop_requested() {
            end_reason = Some("Interrupted by user".to_string());
            break;
        }
        let now = now_ms();

        loop {
            match socket.recv_from(&mut buf) {
                Ok((n, from)) => {
                    if from != peer {
                        continue;
                    }
                    stats.packets_recv += 1;
                    stats.bytes_recv += n as u64;
                    let Some(packet) = packet::unpack(&buf[..n]) else {
                        verbose!("Dropping malformed packet from {peer} ({n} bytes)");
                        continue;
                    };
                    verbose!(
                        "RX flags={:#04x} ack={} chunks={} size={}",
                        packet.flags,
                        packet.ack,
                        packet.num_chunks,
                        packet.data.len()
                    );
                    let feed = conn.feed(now, &packet);
                    transmit(&socket, feed.packets, &mut stats);
                    if !feed.accepted {
                        verbose!("Packet rejected by connection (state={:?})", conn.state());
                        continue;
                    }
                    if conn.state() == ConnState::Online && !bot_started {
                        bot_started = true;
                        let token = conn.security_token();
                        verbose!(
                            "Transport online (security token: {})",
                            if token == packet::TOKEN_UNSUPPORTED {
                                "unsupported".to_string()
                            } else {
                                format!("{token:#010x}")
                            }
                        );
                        let out = bot.on_connect(now);
                        dispatch(out, now, &socket, &mut conn, &mut stats, &mut deadline, &mut directive);
                    }
                    for chunk in feed.chunks {
                        let vital = chunk.flags & CHUNKFLAG_VITAL != 0;
                        if conn.state() != ConnState::Online {
                            break;
                        }
                        verbose!(
                            "Chunk flags={:#04x} seq={} size={} data={}",
                            chunk.flags,
                            chunk.sequence,
                            chunk.data.len(),
                            hex_preview(&chunk.data)
                        );
                        let out = bot.on_message(now, &chunk.data, vital);
                        if let Some(chat) = &mut chat {
                            if let Err(e) = chat.write(&out.events) {
                                error!("Chat output failed: {e}");
                                end_reason = Some(e.to_string());
                                outcome.quit = true;
                                success = false;
                                break 'session;
                            }
                        }
                        dispatch(out, now, &socket, &mut conn, &mut stats, &mut deadline, &mut directive);
                        if directive.is_some() {
                            break;
                        }
                    }
                    if directive.is_some() {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    verbose!("UDP receive error: {e}");
                    break;
                }
            }
        }

        if let Some(d) = directive.take() {
            match d {
                Directive::Reconnect => {
                    reconnect = ReconnectMode::SameAddr;
                    end_reason = Some("Server requested reconnect".to_string());
                }
                Directive::Redirect(port) => {
                    if (1..=65535).contains(&port) {
                        reconnect = ReconnectMode::RedirectPort(port as u16);
                        end_reason = Some(format!("Server requested redirect to port {port}"));
                    } else {
                        reconnect = ReconnectMode::SameAddr;
                        end_reason = Some("Server requested reconnect (bad redirect port)".to_string());
                    }
                }
            }
            break;
        }
        if conn.state() == ConnState::Error {
            end_reason = Some(nonempty(conn.error(), "Connection error"));
            break;
        }

        transmit(&socket, conn.update(now), &mut stats);
        if conn.state() == ConnState::Error {
            end_reason = Some(nonempty(conn.error(), "Connection error"));
            break;
        }

        let mut out = bot.tick(now);
        if config.chat {
            if bot.phase() != Phase::Ingame || bot.spectator() {
                waiting = None;
            } else if now - *waiting.get_or_insert(now) >= 15_000 {
                error!("Server did not confirm spectator mode");
                outcome.quit = true;
                end_reason = Some("Spectator mode unavailable".into());
                break;
            }
            if let Some(line) = chat.as_ref().and_then(|chat| chat.read_line()) {
                if line.trim() == "/quit" {
                    outcome.quit = true;
                    success = true;
                    end_reason = Some("Chat closed".into());
                    break;
                }
                if bot.spectator() {
                    out.vital(crate::messages::say(&line), true);
                } else {
                    error!("Message not sent. Wait for spectator mode.");
                }
            }
        }
        dispatch(out, now, &socket, &mut conn, &mut stats, &mut deadline, &mut directive);
        if directive.is_some() {
            continue;
        }

        let phase = bot.phase();
        if phase == Phase::Ingame {
            ever_ingame = true;
            match ingame_since {
                None => {
                    ingame_since = Some(now);
                    if config.chat {
                        info!("Spectator mode requested on {target}");
                    } else {
                        info!("Ingame on {target} (map '{}') as '{}'; confirming 60 s of continuous play", bot.map_name(), config.name);
                    }
                }
                Some(since) => {
                    if !config.chat && !success && now.saturating_sub(since) >= SUCCESS_INGAME_MS {
                        success = true;
                        info!(
                            "SUCCESS: stayed ingame and non-AFK for 60 s on {target} (map '{}')",
                            bot.map_name()
                        );
                    }
                }
            }
        } else {
            ingame_since = None;
            if handshake_expired(now, deadline) {
                end_reason = Some("Handshake timed out after 20 seconds".to_string());
                break;
            }
        }

        if now >= next_summary {
            info!(
                "Status: uptime={}s server={target} map='{}' phase={:?} sent={} recv={} snapshots={} last_snapshot_tick={} inputs={}",
                now / 1000,
                bot.map_name(),
                phase,
                stats.packets_sent,
                stats.packets_recv,
                bot.snapshots(),
                bot.snapshot_tick(),
                bot.inputs_sent()
            );
            next_summary += SUMMARY_INTERVAL_MS;
        }

        thread::sleep(Duration::from_millis(1));
    }

    let now = now_ms();
    let bye = conn.disconnect(now, Some("ddnet-afk closing"));
    transmit(&socket, bye, &mut stats);
    if reconnect == ReconnectMode::SameAddr {
        *retry = Some(socket);
    }

    outcome.success = success;
    outcome.reached_ingame = ever_ingame;
    outcome.reason = end_reason.unwrap_or_else(|| "Connection closed".to_string());
    outcome.reconnect = reconnect;
    outcome.duration_ms = now_ms();
    outcome.packets_sent = stats.packets_sent;
    outcome.packets_recv = stats.packets_recv;
    outcome.bytes_sent = stats.bytes_sent;
    outcome.bytes_recv = stats.bytes_recv;
    outcome.map = bot.map_name().to_string();
    outcome.snapshot_tick = bot.snapshot_tick();
    outcome
}

pub fn replace_port(target: &str, port: u16) -> String {
    match target.rsplit_once(':') {
        Some((host, _)) if !host.is_empty() => format!("{host}:{port}"),
        _ => format!("{target}:{port}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages;

    #[test]
    fn reconnect_same_port() {
        use crate::connection::{CTRL_CONNECT, CTRL_CONNECTACCEPT, CTRL_CLOSE};
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        server.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let addr = server.local_addr().unwrap().to_string();
        let worker = thread::spawn(move || {
            let mut buf = [0; 1400];
            let mut peers = Vec::new();
            while peers.len() < 2 {
                let (n, peer) = server.recv_from(&mut buf).unwrap();
                let p = packet::unpack(&buf[..n]).unwrap();
                if p.flags != packet::PACKETFLAG_CONTROL || p.data[0] != CTRL_CONNECT {
                    continue;
                }
                peers.push(peer);
                if peers.len() == 2 {
                    let close = packet::control(CTRL_CLOSE, b"done\0", 0, 0);
                    server.send_to(&close, peer).unwrap();
                    break;
                }
                let accept = packet::control(CTRL_CONNECTACCEPT, &[], 0, 0);
                server.send_to(&accept, peer).unwrap();
                let mut msg = vec![1];
                msg.extend(messages::uuid_v3("reconnect@ddnet.org"));
                let mut data = Vec::new();
                packet::encode_chunk(CHUNKFLAG_VITAL, 1, &msg, &mut data).unwrap();
                let p = packet::Packet { flags: 0, ack: 0, num_chunks: 1, data };
                server.send_to(&packet::pack(&p, 0).unwrap(), peer).unwrap();
            }
            assert_eq!(peers[0], peers[1]);
        });
        let mut retry = None;
        let cfg = Config::default();
        let first = run_session(&addr, &cfg, None, &mut retry);
        assert_eq!(first.reconnect, ReconnectMode::SameAddr);
        let second = run_session(&addr, &cfg, None, &mut retry);
        assert_eq!(second.reason, "done");
        assert!(retry.is_none());
        worker.join().unwrap();
    }

    #[test]
    fn handshake_timeout() {
        assert!(!handshake_expired(19_999, 20_000));
        assert!(handshake_expired(20_000, 20_000));
        assert!(handshake_expired(20_001, 20_000));
    }

    #[test]
    fn retry_backoff() {
        let mut b = BACKOFF_MIN_SECS;
        let mut seq = Vec::new();
        for _ in 0..7 {
            seq.push(b);
            b = next_backoff(b, false);
        }
        assert_eq!(seq, vec![2, 4, 8, 16, 32, 60, 60]);
        assert_eq!(next_backoff(b, false), 60);
        assert_eq!(next_backoff(60, true), 2);
        assert_eq!(next_backoff(1, false), 2);
    }

    #[test]
    fn redirect_port() {
        assert_eq!(replace_port("1.2.3.4:8303", 8304), "1.2.3.4:8304");
        assert_eq!(replace_port("[::1]:8303", 8304), "[::1]:8304");
        assert_eq!(replace_port("example.org:8303", 8304), "example.org:8304");
        assert_eq!(replace_port("1.2.3.4", 8304), "1.2.3.4:8304");
    }

    #[test]
    fn unique_connection_ids() {
        let a = connection_id("127.0.0.1:8303");
        thread::sleep(Duration::from_millis(1));
        let b = connection_id("127.0.0.1:8303");
        assert_ne!(a, b);
        assert_ne!(a, [0u8; 16]);
    }

    #[test]
    fn ping_reply_bytes() {
        let msg = messages::ping_reply();
        assert_eq!(msg, vec![47]);
        assert_eq!(
            messages::decode(&msg),
            Some(messages::Incoming::Unknown { id: 23, sys: true })
        );
    }
}
