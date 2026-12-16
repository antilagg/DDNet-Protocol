use std::sync::OnceLock;

use crate::varint;

pub const OFFSET_UUID: i32 = 65536;
pub const NETVERSION: &str = "0.6 626fce9a778df4d4";
pub const DDNET_VERSION: i32 = 20030;
pub const DDNET_VERSION_STR: &str = "20.3";

pub const NETMSG_INFO: i32 = 1;
pub const NETMSG_MAP_CHANGE: i32 = 2;
pub const NETMSG_CON_READY: i32 = 4;
pub const NETMSG_SNAP: i32 = 5;
pub const NETMSG_SNAPEMPTY: i32 = 6;
pub const NETMSG_SNAPSINGLE: i32 = 7;
pub const NETMSG_SNAPSMALL: i32 = 8;
pub const NETMSG_INPUTTIMING: i32 = 9;
pub const NETMSG_READY: i32 = 14;
pub const NETMSG_ENTERGAME: i32 = 15;
pub const NETMSG_INPUT: i32 = 16;
pub const NETMSG_PING: i32 = 22;
pub const NETMSG_PING_REPLY: i32 = 23;

pub const NETMSGTYPE_SV_CHAT: i32 = 3;
pub const NETMSGTYPE_SV_READYTOENTER: i32 = 8;
pub const NETMSGTYPE_CL_SAY: i32 = 17;
pub const NETMSGTYPE_CL_SETTEAM: i32 = 18;
pub const NETMSGTYPE_CL_STARTINFO: i32 = 20;

const EX_NAMES: [&str; 20] = [
    "what-is@ddnet.tw",
    "it-is@ddnet.tw",
    "i-dont-know@ddnet.tw",
    "rcon-type@ddnet.tw",
    "map-details@ddnet.tw",
    "capabilities@ddnet.tw",
    "clientver@ddnet.tw",
    "ping@ddnet.tw",
    "pong@ddnet.tw",
    "checksum-request@ddnet.tw",
    "checksum-response@ddnet.tw",
    "checksum-error@ddnet.tw",
    "redirect@ddnet.org",
    "rcon-cmd-group-start@ddnet.org",
    "rcon-cmd-group-end@ddnet.org",
    "map-reload@ddnet.org",
    "reconnect@ddnet.org",
    "sv-maplist-add@ddnet.org",
    "sv-maplist-start@ddnet.org",
    "sv-maplist-end@ddnet.org",
];
const EX_RCONTYPE: i32 = OFFSET_UUID + 3;
const EX_MAP_DETAILS: i32 = OFFSET_UUID + 4;
const EX_CAPABILITIES: i32 = OFFSET_UUID + 5;
const EX_CLIENTVER: i32 = OFFSET_UUID + 6;
const EX_PINGEX: i32 = OFFSET_UUID + 7;
const EX_PONGEX: i32 = OFFSET_UUID + 8;
const EX_CHECKSUM_REQUEST: i32 = OFFSET_UUID + 9;
const EX_REDIRECT: i32 = OFFSET_UUID + 12;
const EX_MAP_RELOAD: i32 = OFFSET_UUID + 15;
const EX_RECONNECT: i32 = OFFSET_UUID + 16;

const TEEWORLDS_NAMESPACE: [u8; 16] = [
    0xe0, 0x5d, 0xda, 0xaa, 0xc4, 0xe6, 0x4c, 0xfb, 0xb6, 0x42, 0x5d, 0x48, 0xe8, 0x0c, 0x00, 0x29,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Incoming {
    MapChange { map: String, crc: i32, size: i32 },
    MapReload,
    MapDetails { map: String, crc: i32, size: i32 },
    Capabilities { version: i32, flags: i32 },
    ConReady,
    ReadyToEnter,
    Chat { team: i32, id: i32, text: String },
    Snap { tick: i32 },
    InputTiming { tick: i32, time_left: i32 },
    Ping,
    PingEx { id: [u8; 16] },
    ChecksumRequest { id: [u8; 16] },
    Reconnect,
    Redirect { port: i32 },
    RconType { auth: bool },
    PongEx { id: [u8; 16] },
    Unknown { id: i32, sys: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PlayerInput {
    pub direction: i32,
    pub target_x: i32,
    pub target_y: i32,
    pub jump: i32,
    pub fire: i32,
    pub hook: i32,
    pub player_flags: i32,
    pub wanted_weapon: i32,
    pub next_weapon: i32,
    pub prev_weapon: i32,
}

impl PlayerInput {
    pub fn as_array(&self) -> [i32; 10] {
        [
            self.direction,
            self.target_x,
            self.target_y,
            self.jump,
            self.fire,
            self.hook,
            self.player_flags,
            self.wanted_weapon,
            self.next_weapon,
            self.prev_weapon,
        ]
    }
}

pub fn uuid_v3(name: &str) -> [u8; 16] {
    let mut ctx = md5::Context::new();
    ctx.consume(TEEWORLDS_NAMESPACE);
    ctx.consume(name.as_bytes());
    let mut digest = ctx.compute().0;
    digest[6] = (digest[6] & 0x0f) | 0x30;
    digest[8] = (digest[8] & 0x3f) | 0x80;
    digest
}

fn ex_table() -> &'static [(i32, [u8; 16])] {
    static TABLE: OnceLock<Vec<(i32, [u8; 16])>> = OnceLock::new();
    TABLE.get_or_init(|| {
        EX_NAMES
            .iter()
            .enumerate()
            .map(|(i, name)| (OFFSET_UUID + i as i32, uuid_v3(name)))
            .collect()
    })
}

fn ex_uuid(id: i32) -> Option<[u8; 16]> {
    ex_table()
        .iter()
        .find(|(msg_id, _)| *msg_id == id)
        .map(|(_, uuid)| *uuid)
}

fn ex_id(uuid: &[u8; 16]) -> Option<i32> {
    ex_table()
        .iter()
        .find(|(_, u)| u == uuid)
        .map(|(id, _)| *id)
}

pub(crate) struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Reader { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    pub fn int(&mut self) -> Option<i32> {
        let (value, used) = varint::unpack(&self.data[self.pos..])?;
        self.pos += used;
        Some(value)
    }

    pub fn raw(&mut self, len: usize) -> Option<&'a [u8]> {
        if self.remaining() < len {
            return None;
        }
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        Some(slice)
    }

    fn uuid(&mut self) -> Option<[u8; 16]> {
        let raw = self.raw(16)?;
        let mut out = [0u8; 16];
        out.copy_from_slice(raw);
        Some(out)
    }

    fn string(&mut self) -> Option<String> {
        let rest = &self.data[self.pos..];
        let end = rest.iter().position(|&b| b == 0)?;
        let text = String::from_utf8_lossy(&rest[..end]).into_owned();
        self.pos += end + 1;
        Some(text)
    }
}

fn system(id: i32) -> Vec<u8> {
    let mut out = Vec::new();
    varint::pack((id << 1) | 1, &mut out);
    out
}

fn game(id: i32) -> Vec<u8> {
    let mut out = Vec::new();
    varint::pack(id << 1, &mut out);
    out
}

fn extension(id: i32, sys: bool) -> Vec<u8> {
    let mut out = Vec::new();
    varint::pack(if sys { 1 } else { 0 }, &mut out);
    let uuid = ex_uuid(id).expect("known extended message id");
    out.extend_from_slice(&uuid);
    out
}

fn push_int(out: &mut Vec<u8>, value: i32) {
    varint::pack(value, out);
}

fn push_str(out: &mut Vec<u8>, value: &str) {
    out.extend_from_slice(value.as_bytes());
    out.push(0);
}

pub fn decode(data: &[u8]) -> Option<Incoming> {
    let mut r = Reader::new(data);
    let msg_id = r.int()?;
    let mut id = msg_id >> 1;
    let sys = msg_id & 1 != 0;
    if id < 0 || id >= OFFSET_UUID {
        return None;
    }
    let mut extended = false;
    if id == 0 {
        let uuid = r.uuid()?;
        id = ex_id(&uuid)?;
        extended = true;
    } else if !sys {
    }
    if extended {
        if !sys {
            return Some(Incoming::Unknown { id, sys });
        }
        return match id {
            EX_RCONTYPE => Some(Incoming::RconType { auth: r.int()? != 0 }),
            EX_MAP_DETAILS => {
                let map = r.string()?;
                r.raw(32)?;
                let crc = r.int()?;
                let size = r.int()?;
                let _url = r.string()?;
                Some(Incoming::MapDetails { map, crc, size })
            }
            EX_CAPABILITIES => Some(Incoming::Capabilities {
                version: r.int()?,
                flags: r.int()?,
            }),
            EX_CLIENTVER => {
                r.raw(16)?;
                let _version = r.int()?;
                let _version_str = r.string()?;
                Some(Incoming::Unknown { id, sys })
            }
            EX_PINGEX => Some(Incoming::PingEx { id: r.uuid()? }),
            EX_PONGEX => Some(Incoming::PongEx { id: r.uuid()? }),
            EX_CHECKSUM_REQUEST => Some(Incoming::ChecksumRequest { id: r.uuid()? }),
            EX_REDIRECT => Some(Incoming::Redirect { port: r.int()? }),
            EX_MAP_RELOAD => Some(Incoming::MapReload),
            EX_RECONNECT => Some(Incoming::Reconnect),
            _ => Some(Incoming::Unknown { id, sys }),
        };
    }
    if sys {
        match id {
            NETMSG_MAP_CHANGE => {
                let map = r.string()?;
                let crc = r.int()?;
                let size = r.int()?;
                Some(Incoming::MapChange { map, crc, size })
            }
            NETMSG_CON_READY => Some(Incoming::ConReady),
            NETMSG_SNAP | NETMSG_SNAPEMPTY | NETMSG_SNAPSINGLE | NETMSG_SNAPSMALL => {
                Some(Incoming::Snap { tick: r.int()? })
            }
            NETMSG_INPUTTIMING => Some(Incoming::InputTiming {
                tick: r.int()?,
                time_left: r.int()?,
            }),
            NETMSG_PING => Some(Incoming::Ping),
            _ => Some(Incoming::Unknown { id, sys }),
        }
    } else {
        match id {
            NETMSGTYPE_SV_CHAT => Some(Incoming::Chat {
                team: r.int()?,
                id: r.int()?,
                text: r.string()?,
            }),
            NETMSGTYPE_SV_READYTOENTER => Some(Incoming::ReadyToEnter),
            _ => Some(Incoming::Unknown { id, sys }),
        }
    }
}

pub fn client_version(conn_id: &[u8; 16]) -> Vec<u8> {
    let mut out = extension(EX_CLIENTVER, true);
    out.extend_from_slice(conn_id);
    push_int(&mut out, DDNET_VERSION);
    push_str(&mut out, DDNET_VERSION_STR);
    out
}

pub fn client_info(version: &str, password: &str) -> Vec<u8> {
    let mut out = system(NETMSG_INFO);
    push_str(&mut out, version);
    push_str(&mut out, password);
    out
}

pub fn ready() -> Vec<u8> {
    system(NETMSG_READY)
}

pub fn enter_game() -> Vec<u8> {
    system(NETMSG_ENTERGAME)
}

pub fn player_input(last_acked: i32, intended_tick: i32, input: &PlayerInput) -> Vec<u8> {
    let mut out = system(NETMSG_INPUT);
    push_int(&mut out, last_acked);
    push_int(&mut out, intended_tick);
    push_int(&mut out, 40);
    for value in input.as_array() {
        push_int(&mut out, value);
    }
    out
}

pub fn say(text: &str) -> Vec<u8> {
    let mut out = game(NETMSGTYPE_CL_SAY);
    push_int(&mut out, 0);
    push_str(&mut out, text);
    out
}

pub fn set_team(team: i32) -> Vec<u8> {
    let mut out = game(NETMSGTYPE_CL_SETTEAM);
    push_int(&mut out, team);
    out
}

pub fn start_info(name: &str, clan: &str, country: i32, skin: &str) -> Vec<u8> {
    let mut out = game(NETMSGTYPE_CL_STARTINFO);
    push_str(&mut out, name);
    push_str(&mut out, clan);
    push_int(&mut out, country);
    push_str(&mut out, skin);
    push_int(&mut out, 0);
    push_int(&mut out, 0);
    push_int(&mut out, 0);
    out
}

pub fn ping_reply() -> Vec<u8> {
    system(NETMSG_PING_REPLY)
}

pub fn pong_ex(id: &[u8; 16]) -> Vec<u8> {
    let mut out = extension(EX_PONGEX, true);
    out.extend_from_slice(id);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn teeworlds_uuids() {
        let expected = [
            ("clientver@ddnet.tw", "8c00130484613e478787f672b3835bd4"),
            ("ping@ddnet.tw", "bcb43bf5427c36d8b5b87975c8c06aa1"),
            ("pong@ddnet.tw", "d829553014a73a0ab02eb2cee08d2033"),
            ("redirect@ddnet.org", "4efe406a777433f1bfde1806ff6d1528"),
            ("reconnect@ddnet.org", "5f4d5db739473711b04e07a1ff23c970"),
            ("capabilities@ddnet.tw", "f621a5a1f58537758e7341beee79f2b2"),
            ("map-reload@ddnet.org", "9a9b28a319b037d9b1f42cccfba05bac"),
        ];
        for (name, want) in expected {
            assert_eq!(hex(&uuid_v3(name)), want, "uuid of {name}");
        }
        assert_eq!(ex_id(&uuid_v3("clientver@ddnet.tw")), Some(EX_CLIENTVER));
        assert_eq!(ex_id(&uuid_v3("pong@ddnet.tw")), Some(EX_PONGEX));
        assert_eq!(ex_id(&uuid_v3("unknown@example.org")), None);
    }

    #[test]
    fn client_handshake() {
        let id = [7u8; 16];
        let msg = client_version(&id);
        let cv_uuid = uuid_v3("clientver@ddnet.tw");
        assert_eq!(&msg[..1], &[0x01]);
        assert_eq!(&msg[1..17], &cv_uuid);
        assert_eq!(&msg[17..33], &id);
        let mut expected_tail = vec![0xbe, 0xb8, 0x02];
        expected_tail.extend_from_slice(b"20.3\0");
        assert_eq!(&msg[33..], &expected_tail[..]);

        let info = client_info(NETVERSION, "");
        let mut expected = vec![0x03];
        expected.extend_from_slice(NETVERSION.as_bytes());
        expected.push(0);
        expected.push(0);
        assert_eq!(info, expected);

        let info = client_info(NETVERSION, "secret");
        assert!(info.ends_with(b"secret\0"));
    }

    #[test]
    fn message_ids() {
        assert_eq!(ready(), vec![29]);
        assert_eq!(enter_game(), vec![31]);
        assert_eq!(ping_reply(), vec![47]);
        assert_eq!(set_team(0), vec![36, 0]);
        assert_eq!(set_team(-1), vec![36, 0x40]);
        let pong = pong_ex(&[0xab; 16]);
        assert_eq!(&pong[..1], &[0x01]);
        assert_eq!(&pong[1..17], &uuid_v3("pong@ddnet.tw"));
        assert_eq!(&pong[17..], &[0xab; 16]);
    }

    #[test]
    fn input_encoding() {
        let input = PlayerInput { target_x: 1, ..Default::default() };
        let msg = player_input(-1, 12345, &input);
        let mut rest = &msg[..];
        let (wire, used) = varint::unpack(rest).unwrap();
        assert_eq!(wire, 33);
        rest = &rest[used..];
        let (ack, used) = varint::unpack(rest).unwrap();
        assert_eq!(ack, -1);
        rest = &rest[used..];
        let (tick, used) = varint::unpack(rest).unwrap();
        assert_eq!(tick, 12345);
        rest = &rest[used..];
        let (size, used) = varint::unpack(rest).unwrap();
        assert_eq!(size, 40);
        rest = &rest[used..];
        let mut values = Vec::new();
        while !rest.is_empty() {
            let (v, used) = varint::unpack(rest).unwrap();
            values.push(v);
            rest = &rest[used..];
        }
        assert_eq!(values, vec![0, 1, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn start_info_encoding() {
        let msg = start_info("nameless tee", "clan", -1, "default");
        assert_eq!(msg[0], 40);
        let mut rest = &msg[1..];
        let mut strings = Vec::new();
        for _ in 0..2 {
            let end = rest.iter().position(|&b| b == 0).unwrap();
            strings.push(String::from_utf8(rest[..end].to_vec()).unwrap());
            rest = &rest[end + 1..];
        }
        assert_eq!(strings, vec!["nameless tee".to_string(), "clan".to_string()]);
        let (country, used) = varint::unpack(rest).unwrap();
        assert_eq!(country, -1);
        rest = &rest[used..];
        let end = rest.iter().position(|&b| b == 0).unwrap();
        assert_eq!(&rest[..end], b"default");
        rest = &rest[end + 1..];
        assert_eq!(rest, &[0, 0, 0]);
    }

    fn msg(parts: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        for p in parts {
            out.extend_from_slice(p);
        }
        out
    }

    fn int(v: i32) -> Vec<u8> {
        let mut out = Vec::new();
        varint::pack(v, &mut out);
        out
    }

    #[test]
    fn server_messages() {
        let map_change = msg(&[&[5], b"Kobra 4\0", &int(123456), &int(7890)]);
        assert_eq!(
            decode(&map_change),
            Some(Incoming::MapChange { map: "Kobra 4".into(), crc: 123456, size: 7890 })
        );

        assert_eq!(decode(&[9]), Some(Incoming::ConReady));
        assert_eq!(decode(&[11, 42]), Some(Incoming::Snap { tick: 42 }));
        assert_eq!(decode(&[13, 0x40]), Some(Incoming::Snap { tick: -1 }));
        assert_eq!(decode(&[15, 42]), Some(Incoming::Snap { tick: 42 }));
        assert_eq!(
            decode(&[19, 10, 20]),
            Some(Incoming::InputTiming { tick: 10, time_left: 20 })
        );
        assert_eq!(decode(&[45, 0, 0]), Some(Incoming::Ping));
        assert_eq!(decode(&[16]), Some(Incoming::ReadyToEnter));
        assert_eq!(decode(&[15, 5]), Some(Incoming::Snap { tick: 5 }));
        assert_eq!(decode(&[14]), Some(Incoming::Unknown { id: 7, sys: false }));
        assert_eq!(decode(&[36, 0]), Some(Incoming::Unknown { id: 18, sys: false }));
        assert_eq!(decode(&[2, b'h', b'i', 0]), Some(Incoming::Unknown { id: 1, sys: false }));
    }

    #[test]
    fn extended_messages() {
        let ping_id = [0x42u8; 16];
        let pingex = msg(&[&[1], &uuid_v3("ping@ddnet.tw"), &ping_id]);
        assert_eq!(decode(&pingex), Some(Incoming::PingEx { id: ping_id }));

        let redirect = msg(&[&[1], &uuid_v3("redirect@ddnet.org"), &int(8303)]);
        assert_eq!(decode(&redirect), Some(Incoming::Redirect { port: 8303 }));

        let reconnect = msg(&[&[1], &uuid_v3("reconnect@ddnet.org")]);
        assert_eq!(decode(&reconnect), Some(Incoming::Reconnect));

        let reload = msg(&[&[1], &uuid_v3("map-reload@ddnet.org")]);
        assert_eq!(decode(&reload), Some(Incoming::MapReload));

        let caps = msg(&[&[1], &uuid_v3("capabilities@ddnet.tw"), &int(1), &int(3)]);
        assert_eq!(
            decode(&caps),
            Some(Incoming::Capabilities { version: 1, flags: 3 })
        );

        let details = msg(&[
            &[1],
            &uuid_v3("map-details@ddnet.tw"),
            b"Map\0",
            &[0xaa; 32],
            &int(77),
            &int(99),
            b"https://example/map\0",
        ]);
        assert_eq!(
            decode(&details),
            Some(Incoming::MapDetails { map: "Map".into(), crc: 77, size: 99 })
        );

        let checksum = msg(&[&[1], &uuid_v3("checksum-request@ddnet.tw"), &[0x24; 16], &int(4)]);
        assert_eq!(
            decode(&checksum),
            Some(Incoming::ChecksumRequest { id: [0x24; 16] })
        );
    }

    #[test]
    fn invalid_messages() {
        assert_eq!(decode(&[]), None);
        assert_eq!(decode(&[5]), None);
        assert_eq!(decode(&[5, b'a', b'b']), None);
        assert_eq!(decode(&msg(&[&[1], &[0u8; 16]])), None);
        assert_eq!(decode(&msg(&[&[1], &uuid_v3("ping@ddnet.tw"), &[1, 2]])), None);
        assert_eq!(decode(&[19, 10]), None);
        assert_eq!(decode(&[3, 0, 0]), Some(Incoming::Unknown { id: 1, sys: true }));
    }
}
