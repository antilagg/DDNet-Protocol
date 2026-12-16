use crate::config::{truncate_utf8, Config};
use crate::chat::Event;
use crate::roster::Roster;
use crate::messages::{self, Incoming, PlayerInput, NETVERSION};

pub const INPUT_INTERVAL_MS: u64 = 20;
pub const INITIAL_INPUTS: u64 = 5;
pub const JITTER_INTERVAL_MS: u64 = 15_000;
pub const TEAM_INTERVAL_MS: u64 = 60_000;
pub const ACTION_INTERVAL_MS: u64 = 900_000;
pub const ACTION_HOLD_MS: u64 = 200;
const MAX_INTENDED_TICK: i32 = 0x6FFF_FFFF;

const NAME_MAX: usize = 16;
const CLAN_MAX: usize = 12;
const SKIN_MAX: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    AwaitingMap,
    AwaitingConReady,
    AwaitingReadyToEnter,
    Ingame,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub data: Vec<u8>,
    pub vital: bool,
    pub flush: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Directive {
    Reconnect,
    Redirect(i32),
}

#[derive(Debug, Default)]
pub struct Output {
    pub events: Vec<Event>,
    pub messages: Vec<Outgoing>,
    pub logs: Vec<String>,
    pub map_changed: bool,
    pub directive: Option<Directive>,
}

impl Output {
    pub fn vital(&mut self, data: Vec<u8>, flush: bool) {
        self.messages.push(Outgoing { data, vital: true, flush });
    }
}

pub struct Bot {
    roster: Option<Roster>,
    name: String,
    clan: String,
    country: i32,
    skin: String,
    password: String,
    connection_id: [u8; 16],
    phase: Phase,
    map_name: String,
    snapshot_tick: i32,
    snapshots: u64,
    inputs_sent: u64,
    intended_tick: i32,
    target_x: i32,
    next_input_time: u64,
    last_jitter: u64,
    last_team: u64,
    last_action: u64,
    action_until: u64,
    action_dir: i32,
    next_action_dir: i32,
}

impl Bot {
    pub fn new(config: &Config, connection_id: [u8; 16], _now: u64) -> Self {
        Bot {
            roster: config.chat.then(Roster::default),
            name: config.name.clone(),
            clan: config.clan.clone(),
            country: config.country,
            skin: config.skin.clone(),
            password: config.password.clone(),
            connection_id,
            phase: Phase::AwaitingMap,
            map_name: String::new(),
            snapshot_tick: -1,
            snapshots: 0,
            inputs_sent: 0,
            intended_tick: 0,
            target_x: 0,
            next_input_time: 0,
            last_jitter: 0,
            last_team: 0,
            last_action: 0,
            action_until: 0,
            action_dir: 0,
            next_action_dir: -1,
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn spectator(&self) -> bool {
        self.roster.as_ref().and_then(Roster::current).is_some_and(|f| f.spectator())
    }

    pub fn snapshot_tick(&self) -> i32 {
        self.snapshot_tick
    }

    pub fn inputs_sent(&self) -> u64 {
        self.inputs_sent
    }

    pub fn snapshots(&self) -> u64 {
        self.snapshots
    }

    pub fn map_name(&self) -> &str {
        &self.map_name
    }

    fn reset_play(&mut self) {
        if self.roster.is_some() {
            self.roster = Some(Roster::default());
            self.snapshot_tick = -1;
        }
        self.inputs_sent = 0;
        self.intended_tick = 0;
        self.target_x = 0;
        self.next_input_time = 0;
        self.last_jitter = 0;
        self.last_team = 0;
        self.last_action = 0;
        self.action_until = 0;
        self.action_dir = 0;
        self.next_action_dir = -1;
    }

    pub fn on_connect(&mut self, _now: u64) -> Output {
        self.phase = Phase::AwaitingMap;
        self.reset_play();
        let mut out = Output::default();
        out.vital(messages::client_version(&self.connection_id), false);
        out.messages.push(Outgoing {
            data: messages::client_info(NETVERSION, &self.password),
            vital: true,
            flush: true,
        });
        out
    }

    pub fn on_message(&mut self, now: u64, data: &[u8], vital: bool) -> Output {
        let mut out = Output::default();
        let Some(incoming) = messages::decode(data) else {
            return out;
        };
        match incoming {
            Incoming::MapChange { map, .. } => {
                self.map_name = map.clone();
                self.phase = Phase::AwaitingConReady;
                self.reset_play();
                out.map_changed = true;
                out.logs.push(format!("Map change: {map}"));
                out.vital(messages::ready(), true);
            }
            Incoming::ConReady => {
                if self.phase == Phase::AwaitingConReady {
                    self.phase = Phase::AwaitingReadyToEnter;
                    let start_info = messages::start_info(
                        truncate_utf8(&self.name, NAME_MAX),
                        truncate_utf8(&self.clan, CLAN_MAX),
                        self.country,
                        truncate_utf8(&self.skin, SKIN_MAX),
                    );
                    out.vital(start_info, true);
                    out.logs.push("Connection ready; sent start info".to_string());
                }
            }
            Incoming::ReadyToEnter => {
                if self.phase == Phase::AwaitingReadyToEnter {
                    out.vital(messages::enter_game(), true);
                    let team = if self.roster.is_some() { -1 } else { 0 };
                    out.vital(messages::set_team(team), true);
                    self.phase = Phase::Ingame;
                    self.reset_play();
                    self.next_input_time = now;
                    self.last_jitter = now;
                    self.last_team = now;
                    self.last_action = now;
                    out.logs.push(format!(
                        "Entered game on map '{}' as '{}'",
                        self.map_name, self.name
                    ));
                }
            }
            Incoming::Chat { team, id, text } => {
                if let Some(roster) = &self.roster {
                    out.events.push(Event::message(roster.current(), id, team, text));
                }
            }
            Incoming::Snap { tick } => {
                if let Some(roster) = &mut self.roster {
                    let Some(frame) = roster.read(data) else { return out; };
                    let prev = roster.current();
                    if frame.spectator() && !prev.is_some_and(|f| f.spectator()) {
                        out.logs.push("Entered spectator mode".into());
                    }
                    if let Some(old) = prev {
                        for id in frame.ids().filter(|&id| !old.contains(id)) {
                            out.events.push(Event::presence(&frame, id, "join"));
                        }
                        for id in old.ids().filter(|&id| !frame.contains(id)) {
                            out.events.push(Event::presence(old, id, "leave"));
                        }
                    }
                    roster.push(frame);
                }
                self.snapshots += 1;
                if tick > self.snapshot_tick {
                    self.snapshot_tick = tick;
                }
            }
            Incoming::Ping => {
                out.messages.push(Outgoing {
                    data: messages::ping_reply(),
                    vital,
                    flush: true,
                });
            }
            Incoming::PingEx { id } => {
                out.messages.push(Outgoing {
                    data: messages::pong_ex(&id),
                    vital,
                    flush: true,
                });
            }
            Incoming::Reconnect => {
                out.directive = Some(Directive::Reconnect);
                out.logs.push("Server requested reconnect".to_string());
            }
            Incoming::Redirect { port } => {
                out.directive = Some(Directive::Redirect(port));
                out.logs.push(format!("Server requested redirect to port {port}"));
            }
            Incoming::Capabilities { version, flags } => {
                out.logs.push(format!("Server capabilities: version={version} flags={flags:#x}"));
            }
            _ => {}
        }
        out
    }

    pub fn tick(&mut self, now: u64) -> Output {
        let mut out = Output::default();
        if self.phase != Phase::Ingame {
            return out;
        }

        if self.roster.is_some() {
            if !self.spectator() && now.saturating_sub(self.last_team) >= 5000 {
                self.last_team = now;
                out.logs.push("Waiting for spectator mode".into());
                out.vital(messages::set_team(-1), true);
            }
            if now >= self.next_input_time {
                let tick = self.snapshot_tick;
                out.messages.push(Outgoing {
                    data: messages::player_input(tick, tick.saturating_add(1), &PlayerInput::default()),
                    vital: false,
                    flush: true,
                });
                self.inputs_sent += 1;
                self.next_input_time = now + 100;
            }
            return out;
        }

        if now.saturating_sub(self.last_team) >= TEAM_INTERVAL_MS {
            self.last_team = now;
            out.vital(messages::set_team(0), true);
        }

        if now >= self.next_input_time {
            if self.inputs_sent < INITIAL_INPUTS {
                self.target_x = if self.inputs_sent % 2 == 0 { 1 } else { 0 };
            } else if now.saturating_sub(self.last_jitter) >= JITTER_INTERVAL_MS {
                self.target_x = 1 - self.target_x;
                self.last_jitter = now;
            }
            if now.saturating_sub(self.last_action) >= ACTION_INTERVAL_MS {
                self.action_dir = self.next_action_dir;
                self.next_action_dir = -self.next_action_dir;
                self.action_until = now + ACTION_HOLD_MS;
                self.last_action = now;
                out.logs.push(format!(
                    "Pressed {} for {} ms to keep the session active",
                    if self.action_dir < 0 { "A" } else { "D" },
                    ACTION_HOLD_MS
                ));
            }
            let direction = if now < self.action_until { self.action_dir } else { 0 };
            let input = PlayerInput { direction, target_x: self.target_x, ..Default::default() };
            out.messages.push(Outgoing {
                data: messages::player_input(self.snapshot_tick, self.intended_tick, &input),
                vital: false,
                flush: true,
            });
            self.inputs_sent += 1;
            self.intended_tick = if self.intended_tick >= MAX_INTENDED_TICK {
                0
            } else {
                self.intended_tick + 1
            };
            self.next_input_time += INPUT_INTERVAL_MS;
            if self.next_input_time <= now {
                self.next_input_time = now + INPUT_INTERVAL_MS;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::{
        ping_reply, pong_ex, uuid_v3, PlayerInput,
    };
    use crate::varint;

    fn ingame_bot(now: u64) -> (Bot, Output) {
        let mut bot = Bot::new(&Config::default(), [9u8; 16], now);
        let mut all = bot.on_connect(now);
        let r = bot.on_message(now, &[5, b'M', b'1', 0, 1, 2], true);
        all.messages.extend(r.messages);
        let r = bot.on_message(now, &[9], true);
        all.messages.extend(r.messages);
        let r = bot.on_message(now, &[16], true);
        all.messages.extend(r.messages);
        assert_eq!(bot.phase(), Phase::Ingame);
        (bot, all)
    }

    fn input_fields(data: &[u8]) -> (i32, i32, i32, i32) {
        let mut ints = Vec::new();
        let mut rest = data;
        while !rest.is_empty() {
            let (v, used) = varint::unpack(rest).unwrap();
            ints.push(v);
            rest = &rest[used..];
        }
        assert_eq!(ints.len(), 14, "INPUT has 4 header ints + 10 input ints");
        assert_eq!(ints[0], 33);
        assert_eq!(ints[3], 40);
        (ints[1], ints[2], ints[5], ints[4])
    }

    #[test]
    fn handshake_order() {
        let mut bot = Bot::new(&Config::default(), [3u8; 16], 0);
        let out = bot.on_connect(0);
        assert_eq!(out.messages.len(), 2);
        let cv = &out.messages[0];
        assert!(cv.vital && !cv.flush);
        assert_eq!(cv.data[0], 0x01);
        assert_eq!(&cv.data[1..17], &uuid_v3("clientver@ddnet.tw"));
        assert_eq!(&cv.data[17..33], &[3u8; 16]);
        let info = &out.messages[1];
        assert!(info.vital && info.flush);
        assert_eq!(info.data[0], 0x03);
        assert!(info.data[1..].starts_with(NETVERSION.as_bytes()));
        assert_eq!(bot.phase(), Phase::AwaitingMap);
    }

    #[test]
    fn join_sequence() {
        let mut bot = Bot::new(&Config::default(), [0u8; 16], 100);
        bot.on_connect(100);

        let out = bot.on_message(100, &[5, b'T', b'e', b's', b't', 0, 0, 0], true);
        assert_eq!(out.messages.len(), 1);
        assert_eq!(out.messages[0].data, vec![29]);
        assert!(out.messages[0].vital && out.messages[0].flush);
        assert!(out.messages[0].data == messages::ready());
        assert!(out.map_changed);
        assert_eq!(bot.map_name(), "Test");
        assert_eq!(bot.phase(), Phase::AwaitingConReady);

        let out = bot.on_message(110, &[9], true);
        assert_eq!(out.messages.len(), 1);
        assert!(out.messages[0].data.starts_with(&[40]));
        assert!(out.messages[0].data.ends_with(b"nameless tee\0\0\x40default\0\0\0\0"));
        assert!(out.messages[0].vital && out.messages[0].flush);
        assert_eq!(bot.phase(), Phase::AwaitingReadyToEnter);

        let out = bot.on_message(120, &[16], true);
        assert_eq!(out.messages.len(), 2);
        assert_eq!(out.messages[0].data, vec![31]);
        assert_eq!(out.messages[1].data, vec![36, 0]);
        assert!(out.messages.iter().all(|m| m.vital && m.flush));
        assert_eq!(bot.phase(), Phase::Ingame);

        assert!(bot.on_message(130, &[9], true).messages.is_empty());
        assert!(bot.on_message(130, &[16], true).messages.is_empty());
    }

    #[test]
    fn initial_aim_and_ack() {
        let (mut bot, _) = ingame_bot(1000);
        let mut seen = Vec::new();
        let mut now = 1000;
        for i in 0..5 {
            let out = bot.tick(now);
            assert_eq!(out.messages.len(), 1, "tick {i}");
            let m = &out.messages[0];
            assert!(!m.vital && m.flush);
            assert_eq!(m.data[0], 33);
            let (ack, tick, tx, _) = input_fields(&m.data);
            assert_eq!(ack, -1);
            assert_eq!(tick, i);
            assert_eq!(tx, if i % 2 == 0 { 1 } else { 0 });
            seen.push(tx);
            now += 20;
        }
        assert_eq!(seen, vec![1, 0, 1, 0, 1]);
        assert_eq!(bot.inputs_sent(), 5);
        assert!(bot.tick(now - 1).messages.is_empty());
        assert!(bot.tick(now + 1000).messages.len() == 1);
    }

    #[test]
    fn ack_latest_snapshot() {
        let (mut bot, _) = ingame_bot(1000);
        assert_eq!(bot.snapshot_tick(), -1);
        assert_eq!(bot.snapshots(), 0);
        let out = bot.tick(1000);
        assert_eq!(input_fields(&out.messages[0].data).0, -1);

        bot.on_message(1010, &[15, 42], true);
        assert_eq!(bot.snapshot_tick(), 42);
        let out = bot.tick(1020);
        assert_eq!(input_fields(&out.messages[0].data).0, 42);

        bot.on_message(1030, &[15, 10], true);
        assert_eq!(bot.snapshot_tick(), 42);
        assert_eq!(bot.snapshots(), 2);
        let out = bot.tick(1040);
        assert_eq!(input_fields(&out.messages[0].data).0, 42);
        let (_, t3, _, _) = input_fields(&out.messages[0].data);
        let (_, t4, _, _) = input_fields(&bot.tick(1060).messages[0].data);
        assert_eq!(t4, t3 + 1);
    }

    #[test]
    fn jitter_and_team_resync() {
        let (mut bot, _) = ingame_bot(1000);
        for i in 0..5 {
            let out = bot.tick(1000 + i * 20);
            assert_eq!(out.messages.len(), 1);
        }
        let out = bot.tick(15_980);
        assert_eq!(input_fields(&out.messages[0].data).2, 1);
        let out = bot.tick(16_000);
        let inputs: Vec<_> = out.messages.iter().filter(|m| m.data[0] == 33).collect();
        assert_eq!(inputs.len(), 1);
        assert_eq!(input_fields(&inputs[0].data).2, 0);
        assert!(!out.messages.iter().any(|m| m.data == vec![36, 0]));

        let out = bot.tick(16_020);
        let inputs: Vec<_> = out.messages.iter().filter(|m| m.data[0] == 33).collect();
        assert_eq!(input_fields(&inputs[0].data).2, 0);

        let out = bot.tick(61_000);
        let team: Vec<_> = out.messages.iter().filter(|m| m.data == vec![36, 0]).collect();
        assert_eq!(team.len(), 1);
        assert!(team[0].vital && team[0].flush);
    }

    #[test]
    fn ping_reliability() {
        let (mut bot, _) = ingame_bot(1000);
        let ping = [45u8, 0, 0];
        let out = bot.on_message(1010, &ping, false);
        assert_eq!(out.messages.len(), 1);
        assert_eq!(out.messages[0].data, ping_reply());
        assert!(!out.messages[0].vital && out.messages[0].flush);

        let out = bot.on_message(1020, &ping, true);
        assert!(out.messages[0].vital && out.messages[0].flush);

        let id = [0x5cu8; 16];
        let mut pingex = vec![0x01];
        pingex.extend_from_slice(&uuid_v3("ping@ddnet.tw"));
        pingex.extend_from_slice(&id);
        let out = bot.on_message(1030, &pingex, true);
        assert_eq!(out.messages.len(), 1);
        assert_eq!(out.messages[0].data, pong_ex(&id));
        assert!(out.messages[0].vital && out.messages[0].flush);
        let out = bot.on_message(1040, &pingex, false);
        assert!(!out.messages[0].vital);
    }

    #[test]
    fn spectator_inputs() {
        let config = Config { chat: true, ..Config::default() };
        let mut bot = Bot::new(&config, [0; 16], 0);
        bot.on_message(0, &[5, b'M', 0, 1, 2], true);
        bot.on_message(1, &[9], true);
        let start = bot.on_message(2, &[16], true);
        assert_eq!(start.messages[1].data, vec![36, 64]);
        let out = bot.tick(ACTION_INTERVAL_MS + 2);
        assert!(out.messages.iter().all(|m| m.data != messages::set_team(0)));
        let input = out.messages.iter().find(|m| m.data[0] == 33).unwrap();
        let (_, _, x, direction) = input_fields(&input.data);
        assert_eq!((x, direction), (0, 0));
    }

    #[test]
    fn rejoin_after_map_change() {
        let (mut bot, _) = ingame_bot(1000);
        for i in 0..5 {
            bot.tick(1000 + i * 20);
        }
        bot.on_message(1100, &[15, 42], true);
        assert_eq!(bot.snapshot_tick(), 42);

        let out = bot.on_message(1200, &[5, b'M', b'2', 0, 7, 8], true);
        assert!(out.map_changed);
        assert_eq!(out.messages.len(), 1);
        assert_eq!(out.messages[0].data, vec![29]);
        assert_eq!(bot.phase(), Phase::AwaitingConReady);
        assert_eq!(bot.map_name(), "M2");
        assert!(bot.tick(1300).messages.is_empty());

        let out = bot.on_message(1310, &[9], true);
        assert!(out.messages[0].data.starts_with(&[40]));
        let out = bot.on_message(1320, &[16], true);
        assert_eq!(out.messages.len(), 2);
        assert_eq!(bot.phase(), Phase::Ingame);
        let out = bot.tick(1320);
        let m = out.messages.iter().find(|m| m.data[0] == 33).expect("input after re-enter");
        let (ack, tick, tx, _) = input_fields(&m.data);
        assert_eq!(ack, 42);
        assert_eq!(tick, 0);
        assert_eq!(tx, 1);
    }

    #[test]
    fn reconnect_and_redirect() {
        let (mut bot, _) = ingame_bot(1000);
        let mut reconnect = vec![0x01];
        reconnect.extend_from_slice(&uuid_v3("reconnect@ddnet.org"));
        let out = bot.on_message(1010, &reconnect, true);
        assert_eq!(out.directive, Some(Directive::Reconnect));
        assert!(out.messages.is_empty());

        let mut redirect = vec![0x01];
        redirect.extend_from_slice(&uuid_v3("redirect@ddnet.org"));
        varint::pack(8303, &mut redirect);
        let out = bot.on_message(1020, &redirect, true);
        assert_eq!(out.directive, Some(Directive::Redirect(8303)));

        for garbage in [&b""[..], &b"\x05abc"[..], &[3, 0, 0][..], &[15][..], &[255, 255, 255, 255, 255, 255][..]] {
            let out = bot.on_message(1030, garbage, true);
            assert!(out.messages.is_empty(), "garbage {garbage:?}");
            assert!(out.directive.is_none());
        }
    }

    #[test]
    fn movement_timing() {
        let (mut bot, _) = ingame_bot(1000);
        let mut direction = |now: u64| -> (i32, bool) {
            let out = bot.tick(now);
            let input = out
                .messages
                .iter()
                .find(|m| m.data[0] == 33)
                .expect("expected an INPUT message");
            let pressed = out.logs.iter().any(|l| l.starts_with("Pressed"));
            (input_fields(&input.data).3, pressed)
        };
        assert_eq!(direction(1000), (0, false));
        assert_eq!(direction(900_980), (0, false));
        let (d, logged) = direction(901_000);
        assert_eq!(d, -1);
        assert!(logged);
        for step in 1..10 {
            assert_eq!(direction(901_000 + step * 20), (-1, false));
        }
        assert_eq!(direction(901_200), (0, false));
        assert_eq!(direction(1_800_980), (0, false));
        assert_eq!(direction(1_801_000), (1, true));
        for step in 1..10 {
            assert_eq!(direction(1_801_000 + step * 20), (1, false));
        }
        assert_eq!(direction(1_801_200), (0, false));
    }

    #[test]
    fn neutral_input() {
        let input = PlayerInput::default();
        let built = messages::player_input(-1, 0, &input);
        let (ack, tick, tx, dir) = input_fields(&built);
        assert_eq!((ack, tick, tx, dir), (-1, 0, 0, 0));
    }
}
