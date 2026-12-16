#[macro_use]
mod log;

mod bot;
mod chat;
mod roster;
mod config;
mod connection;
mod huffman;
mod messages;
mod net;
mod packet;
mod serverlist;
mod varint;

use std::collections::HashMap;
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use config::{parse_args, Config, HELP};
use net::{next_backoff, ReconnectMode, BACKOFF_MIN_SECS};
use serverlist::Candidate;

const BLACKLIST_SECS: u64 = 300;
const MAX_RECONNECT_CHAIN: u32 = 5;

fn seed() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9e37_79b9_7f4a_7c15)
        ^ (std::process::id() as u64) << 32
}

fn next_random(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    x.wrapping_mul(0x2545_f491_4f6c_dd1d)
}

fn run(cfg: Config) -> ExitCode {
    let mut chat = if cfg.chat {
        match chat::Chat::open(&cfg) {
            Ok(chat) => Some(chat),
            Err(e) => {
                error!("Cannot open chat log: {e}");
                return ExitCode::FAILURE;
            }
        }
    } else { None };
    log::set_verbose(cfg.verbose);
    net::start_timer();
    net::init_signals();

    info!(
        "{} starting: name='{}' server={} verbose={} once={}",
        if cfg.chat { "chat" } else { "join" },
        cfg.name,
        cfg.server.as_deref().unwrap_or("<master list>"),
        cfg.verbose,
        cfg.once
    );

    let mut target: Option<String> = None;
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut blacklist: HashMap<String, Instant> = HashMap::new();
    let mut backoff = BACKOFF_MIN_SECS;
    let mut chain: u32 = 0;
    let mut retry = None;
    let mut rng = seed();
    let mut code = ExitCode::SUCCESS;

    loop {
        if net::stop_requested() {
            break;
        }

        if target.is_none() {
            if let Some(explicit) = &cfg.server {
                target = Some(explicit.clone());
            } else {
                let now = Instant::now();
                blacklist.retain(|_, until| *until > now);
                let available: Vec<Candidate> = candidates
                    .iter()
                    .filter(|c| !blacklist.contains_key(&c.addr))
                    .cloned()
                    .collect();
                if available.is_empty() {
                    match serverlist::fetch() {
                        Ok(list) if !list.is_empty() => {
                            info!("Master list returned {} eligible 0.6 servers", list.len());
                            candidates = list;
                        }
                        Ok(_) => {
                            error!("Master list returned no eligible 0.6 servers");
                            if cfg.once {
                                code = ExitCode::FAILURE;
                                break;
                            }
                            if !net::wait_or_stop(Duration::from_secs(5)) {
                                break;
                            }
                            continue;
                        }
                        Err(e) => {
                            error!("Could not fetch server list: {e}");
                            if cfg.once {
                                code = ExitCode::FAILURE;
                                break;
                            }
                            if !net::wait_or_stop(Duration::from_secs(5)) {
                                break;
                            }
                            continue;
                        }
                    }
                }
                let pool: Vec<Candidate> = candidates
                    .iter()
                    .filter(|c| !blacklist.contains_key(&c.addr))
                    .cloned()
                    .collect();
                if pool.is_empty() {
                    let wait = blacklist
                        .values()
                        .min()
                        .map(|until| until.saturating_duration_since(Instant::now()))
                        .unwrap_or(Duration::from_secs(5))
                        .min(Duration::from_secs(10));
                    info!(
                        "All known servers are temporarily blacklisted; waiting {} ms",
                        wait.as_millis()
                    );
                    if !net::wait_or_stop(wait) {
                        break;
                    }
                    continue;
                }
                let r = next_random(&mut rng);
                let chosen = serverlist::pick(&pool, r).expect("pool is non-empty");
                info!(
                    "Selected {} ({}, players {}/{}, map '{}')",
                    chosen.addr, chosen.name, chosen.clients, chosen.max_clients, chosen.map
                );
                target = Some(chosen.addr);
            }
        }

        let addr = target.clone().expect("target selected");
        info!("Connecting to {addr}");
        let outcome = net::run_session(&addr, &cfg, chat.as_mut(), &mut retry);
        if outcome.reconnect == ReconnectMode::None {
            info!(
                "Session with {addr} ended: {} (success={}, reached_ingame={}, {} ms, tx={} pkts/{} B, rx={} pkts/{} B, last_snapshot_tick={})",
                outcome.reason,
                outcome.success,
                outcome.reached_ingame,
                outcome.duration_ms,
                outcome.packets_sent,
                outcome.bytes_sent,
                outcome.packets_recv,
                outcome.bytes_recv,
                outcome.snapshot_tick
            );
        }

        if outcome.quit {
            if !outcome.success { code = ExitCode::FAILURE; }
            break;
        }
        if !outcome.reached_ingame && outcome.reconnect == ReconnectMode::None {
            error!("Session with {addr} failed: {}", outcome.reason);
        }

        if cfg.once && outcome.reconnect != ReconnectMode::SameAddr {
            if !outcome.success && !outcome.reached_ingame {
                code = ExitCode::FAILURE;
            }
            break;
        }
        if net::stop_requested() {
            break;
        }

        match outcome.reconnect {
            ReconnectMode::SameAddr if chain < MAX_RECONNECT_CHAIN => {
                chain += 1;
                if !net::wait_or_stop(Duration::from_millis(250 * u64::from(chain))) {
                    break;
                }
                info!("Reconnecting to {addr} as requested by server (attempt {chain})");
                continue;
            }
            ReconnectMode::RedirectPort(port) if chain < MAX_RECONNECT_CHAIN => {
                chain += 1;
                let new_addr = net::replace_port(&addr, port);
                info!("Redirecting to {new_addr} as requested by server (attempt {chain})");
                target = Some(new_addr);
                continue;
            }
            ReconnectMode::SameAddr | ReconnectMode::RedirectPort(_) => {
                error!("Reconnect/redirect limit reached for {addr}");
                if cfg.server.is_some() || cfg.once {
                    code = ExitCode::FAILURE;
                    break;
                }
                retry = None;
            }
            ReconnectMode::None => {}
        }
        chain = 0;

        let delay_secs = if outcome.success {
            backoff = BACKOFF_MIN_SECS;
            backoff
        } else {
            let current = backoff;
            backoff = next_backoff(backoff, false);
            current
        };

        target = None;
        if cfg.server.is_none() {
            blacklist.insert(
                addr.clone(),
                Instant::now() + Duration::from_secs(BLACKLIST_SECS),
            );
            verbose!("Temporarily blacklisted {addr} for {BLACKLIST_SECS} s");
        }
        info!("Waiting {delay_secs} s before next connection");
        if !net::wait_or_stop(Duration::from_secs(delay_secs)) {
            break;
        }
    }

    net::stop_timer();
    info!("disconnect");
    code
}

pub fn cli() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&args) {
        Ok(None) => {
            println!("{HELP}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}\n\n{HELP}");
            ExitCode::from(2)
        }
        Ok(Some(cfg)) => run(cfg),
    }
}
