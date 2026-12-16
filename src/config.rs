use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_NAME: &str = "nameless tee";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub chat: bool,
    pub json: bool,
    pub log: Option<String>,
    pub name: String,
    pub server: Option<String>,
    pub clan: String,
    pub country: i32,
    pub skin: String,
    pub password: String,
    pub verbose: bool,
    pub once: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            chat: false,
            json: false,
            log: None,
            name: DEFAULT_NAME.to_string(),
            server: None,
            clan: String::new(),
            country: -1,
            skin: "default".to_string(),
            password: String::new(),
            verbose: false,
            once: false,
        }
    }
}

pub const HELP: &str = "\
Headless DDNet 0.6 client

USAGE:
    ddnet-protocol join [host:port] [OPTIONS]
    ddnet-protocol chat <host:port> [--json] [--log <file>] [OPTIONS]
    ddnet-afk [OPTIONS]

CHAT:
    Join as a spectator. Enter a line to send it, or /quit to disconnect.
    --json               Write one JSON event per line to stdout
    --log <file>         Append events to a file in the same format

OPTIONS:
    --name <name>        Player name to connect with (default: nameless tee)
    --server <host:port> Connect to a specific server instead of picking from the master list
    --clan <clan>        Clan shown next to the name (default: empty)
    --country <code>     Country code passed to the server (default: -1)
    --skin <skin>        Skin name (default: default)
    --password <pass>    Server password, if any (default: empty)
    --verbose            Log protocol details
    --once               Exit after the first connection ends instead of reconnecting
    -h, --help           Show this help";

fn split_option(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((flag, value)) => (flag, Some(value)),
        None => (arg, None),
    }
}

pub fn parse_args(args: &[String]) -> Result<Option<Config>, String> {
    let mut cfg = Config::default();
    let mut i = 0usize;
    if let Some(mode @ ("join" | "chat")) = args.first().map(String::as_str) {
        cfg.chat = mode == "chat";
        i = 1;
        if let Some(addr) = args.get(i).filter(|s| !s.starts_with('-')) {
            cfg.server = Some(addr.clone());
            i += 1;
        }
    }
    while i < args.len() {
        let arg = &args[i];
        let (flag, inline) = split_option(arg);
        let mut take_value = |flag: &str| -> Result<String, String> {
            if let Some(v) = inline {
                return Ok(v.to_string());
            }
            i += 1;
            args.get(i)
                .cloned()
                .ok_or_else(|| format!("missing value for {flag}"))
        };
        match flag {
            "-h" | "--help" => return Ok(None),
            "--name" => cfg.name = take_value(flag)?,
            "--server" if cfg.server.is_none() => cfg.server = Some(take_value(flag)?),
            "--server" => return Err("server specified twice".into()),
            "--json" if cfg.chat && inline.is_none() => cfg.json = true,
            "--log" if cfg.chat => cfg.log = Some(take_value(flag)?),
            "--clan" => cfg.clan = take_value(flag)?,
            "--skin" => cfg.skin = take_value(flag)?,
            "--password" => cfg.password = take_value(flag)?,
            "--country" => {
                let value = take_value(flag)?;
                cfg.country = value
                    .parse::<i32>()
                    .map_err(|_| format!("invalid integer for --country: {value}"))?;
            }
            "--verbose" => {
                if inline.is_some() {
                    return Err("--verbose does not take a value".to_string());
                }
                cfg.verbose = true;
            }
            "--once" => {
                if inline.is_some() {
                    return Err("--once does not take a value".to_string());
                }
                cfg.once = true;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 1;
    }
    if cfg.chat && cfg.server.as_deref().is_none_or(|s| s.trim().is_empty()) {
        return Err("chat requires a server address".into());
    }
    if cfg.name.is_empty() {
        return Err("--name must not be empty".to_string());
    }
    if cfg.skin.is_empty() {
        return Err("--skin must not be empty".to_string());
    }
    Ok(Some(cfg))
}

pub fn truncate_utf8(input: &str, max_bytes: usize) -> &str {
    if input.len() <= max_bytes {
        return input;
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    &input[..end]
}

pub fn timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_utc(secs)
}

fn format_utc(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    let mut out = String::new();
    let _ = write!(out, "{y:04}-{mo:02}-{d:02} {h:02}:{m:02}:{s:02}");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn modes() {
        let join = parse_args(&args(&["join", "localhost:8303"])).unwrap();
        assert_eq!(join, parse_args(&args(&["--server", "localhost:8303"])).unwrap());
        let chat = parse_args(&args(&["chat", "--server=localhost:8303", "--json", "--log", "out"])).unwrap().unwrap();
        assert!(chat.chat && chat.json);
        assert_eq!(chat.log.as_deref(), Some("out"));
        assert!(parse_args(&args(&["chat"])).is_err());
        assert!(parse_args(&args(&["join", "--json"])).is_err());
        assert!(parse_args(&args(&["chat", "one:1", "--server", "two:2"])).is_err());
    }

    #[test]
    fn defaults() {
        let cfg = parse_args(&args(&[])).unwrap().unwrap();
        assert_eq!(cfg, Config::default());
        assert_eq!(cfg.name, "nameless tee");
        assert_eq!(cfg.server, None);
        assert_eq!(cfg.country, -1);
        assert_eq!(cfg.skin, "default");
        assert!(!cfg.verbose && !cfg.once);
    }

    #[test]
    fn cli_flags() {
        let cfg = parse_args(&args(&[
            "--name", "bob",
            "--server=1.2.3.4:8303",
            "--clan", "cl",
            "--country", "90",
            "--skin=default",
            "--password=p w",
            "--verbose",
            "--once",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(cfg.name, "bob");
        assert_eq!(cfg.server.as_deref(), Some("1.2.3.4:8303"));
        assert_eq!(cfg.clan, "cl");
        assert_eq!(cfg.country, 90);
        assert_eq!(cfg.skin, "default");
        assert_eq!(cfg.password, "p w");
        assert!(cfg.verbose);
        assert!(cfg.once);
    }

    #[test]
    fn help_and_errors() {
        assert!(parse_args(&args(&["--help"])).unwrap().is_none());
        assert!(parse_args(&args(&["-h"])).unwrap().is_none());
        assert!(parse_args(&args(&["--name"])).is_err());
        assert!(parse_args(&args(&["--server"])).is_err());
        assert!(parse_args(&args(&["--country", "abc"])).is_err());
        assert!(parse_args(&args(&["--bogus"])).is_err());
        assert!(parse_args(&args(&["positional"])).is_err());
        assert!(parse_args(&args(&["--once=1"])).is_err());
        assert!(parse_args(&args(&["--name="])).is_err());
    }

    #[test]
    fn utf8_truncation() {
        assert_eq!(truncate_utf8("hello", 10), "hello");
        assert_eq!(truncate_utf8("hello", 3), "hel");
        assert_eq!(truncate_utf8("ağb", 3), "ağ");
        assert_eq!(truncate_utf8("ağb", 2), "a");
    }

    #[test]
    fn utc_dates() {
        assert_eq!(format_utc(0), "1970-01-01 00:00:00");
        assert_eq!(format_utc(1_700_000_000), "2023-11-14 22:13:20");
        assert_eq!(format_utc(951_782_400), "2000-02-29 00:00:00");
    }
}
