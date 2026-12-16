use std::collections::VecDeque;

use crate::packet::{
    self, Chunk, Packet, CHUNKFLAG_RESEND, CHUNKFLAG_VITAL, NET_MAX_PACKET_CHUNKS, NET_MAX_PACKETSIZE,
    NET_MAX_SEQUENCE, NET_PACKET_HEADER_SIZE, PACKETFLAG_CONTROL, PACKETFLAG_RESEND, TOKEN_UNKNOWN,
    TOKEN_UNSUPPORTED,
};

pub const CTRL_KEEPALIVE: u8 = 0;
pub const CTRL_CONNECT: u8 = 1;
pub const CTRL_CONNECTACCEPT: u8 = 2;
pub const CTRL_ACCEPT: u8 = 3;
pub const CTRL_CLOSE: u8 = 4;

const CONN_TIMEOUT_MS: u64 = 10_000;
const RESEND_INTERVAL_MS: u64 = 1_000;
const RESEND_REQUEST_INTERVAL_MS: u64 = 100;
const FLUSH_INTERVAL_MS: u64 = 500;
const KEEPALIVE_INTERVAL_MS: u64 = 1_000;
const CONNECT_INTERVAL_MS: u64 = 500;
const PAYLOAD_LIMIT: usize = NET_MAX_PACKETSIZE - NET_PACKET_HEADER_SIZE - 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnState {
    Offline,
    Connect,
    Online,
    Error,
}

#[derive(Debug, Default)]
pub struct FeedResult {
    pub accepted: bool,
    pub chunks: Vec<Chunk>,
    pub packets: Vec<Vec<u8>>,
}

#[derive(Debug, Clone)]
struct ResendEntry {
    sequence: u16,
    flags: u8,
    data: Vec<u8>,
    first_send: u64,
    last_send: u64,
}

#[derive(Debug, Default)]
struct PendingPacket {
    packet_flags: u8,
    num_chunks: usize,
    data: Vec<u8>,
}

pub struct Connection {
    state: ConnState,
    sequence: i32,
    ack: i32,
    peer_ack: i32,
    remote_closed: bool,
    timed_out: bool,
    security_token: i32,
    last_send: u64,
    last_recv: u64,
    last_resend: u64,
    resend_requested: bool,
    buffer: VecDeque<ResendEntry>,
    pending: PendingPacket,
    error: String,
}

impl Connection {
    pub fn new() -> Self {
        Connection {
            state: ConnState::Offline,
            sequence: 0,
            ack: 0,
            peer_ack: 0,
            remote_closed: false,
            timed_out: false,
            security_token: TOKEN_UNKNOWN,
            last_send: 0,
            last_recv: 0,
            last_resend: 0,
            resend_requested: false,
            buffer: VecDeque::new(),
            pending: PendingPacket::default(),
            error: String::new(),
        }
    }

    pub fn state(&self) -> ConnState {
        self.state
    }

    pub fn error(&self) -> &str {
        &self.error
    }

    pub fn security_token(&self) -> i32 {
        self.security_token
    }

    #[allow(dead_code)]
    pub fn sequence(&self) -> i32 {
        self.sequence
    }

    #[allow(dead_code)]
    pub fn ack(&self) -> i32 {
        self.ack
    }

    #[allow(dead_code)]
    pub fn peer_ack(&self) -> i32 {
        self.peer_ack
    }

    #[allow(dead_code)]
    pub fn timed_out(&self) -> bool {
        self.timed_out
    }

    pub fn has_pending(&self) -> bool {
        self.pending.num_chunks > 0 || self.pending.packet_flags & PACKETFLAG_RESEND != 0
    }

    #[allow(dead_code)]
    pub fn unacked_count(&self) -> usize {
        self.buffer.len()
    }

    fn reset(&mut self) {
        self.sequence = 0;
        self.ack = 0;
        self.peer_ack = 0;
        self.remote_closed = false;
        self.timed_out = false;
        self.state = ConnState::Offline;
        self.security_token = TOKEN_UNKNOWN;
        self.last_send = 0;
        self.last_recv = 0;
        self.last_resend = 0;
        self.resend_requested = false;
        self.buffer.clear();
        self.pending = PendingPacket::default();
    }

    fn send_connect(&mut self, now: u64) -> Vec<Vec<u8>> {
        self.last_send = now;
        vec![packet::control(
            CTRL_CONNECT,
            b"TKEN",
            self.ack as u16,
            self.security_token,
        )]
    }

    fn send_control(&mut self, now: u64, msg: u8, extra: &[u8]) -> Vec<u8> {
        self.last_send = now;
        packet::control(msg, extra, self.ack as u16, self.security_token)
    }

    pub fn connect(&mut self, now: u64) -> Vec<Vec<u8>> {
        if self.state != ConnState::Offline {
            return Vec::new();
        }
        self.reset();
        self.error.clear();
        self.state = ConnState::Connect;
        self.send_connect(now)
    }

    pub fn disconnect(&mut self, now: u64, reason: Option<&str>) -> Vec<Vec<u8>> {
        if self.state == ConnState::Offline {
            return Vec::new();
        }
        let mut out = Vec::new();
        if !self.remote_closed && !self.timed_out {
            let mut extra = Vec::new();
            if let Some(reason) = reason {
                extra.extend_from_slice(reason.as_bytes());
                extra.push(0);
            }
            out.push(self.send_control(now, CTRL_CLOSE, &extra));
        }
        if let Some(reason) = reason {
            self.error = reason.to_string();
        }
        self.reset();
        out
    }

    pub fn flush(&mut self, now: u64) -> Option<Vec<u8>> {
        if !self.has_pending() {
            return None;
        }
        let packet = Packet {
            flags: self.pending.packet_flags,
            ack: self.ack as u16,
            num_chunks: self.pending.num_chunks as u8,
            data: std::mem::take(&mut self.pending.data),
        };
        match packet::pack(&packet, self.security_token) {
            Ok(raw) => {
                self.last_send = now;
                self.pending = PendingPacket::default();
                Some(raw)
            }
            Err(_) => None,
        }
    }

    fn queue_chunk(
        &mut self,
        now: u64,
        flags: u8,
        data: &[u8],
        sequence: i32,
    ) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        if matches!(self.state, ConnState::Offline | ConnState::Error) {
            return out;
        }
        if self.pending.data.len() + data.len() + 3 > PAYLOAD_LIMIT
            || self.pending.num_chunks == NET_MAX_PACKET_CHUNKS
        {
            if let Some(raw) = self.flush(now) {
                out.push(raw);
            }
        }
        if packet::encode_chunk(flags, sequence as u16, data, &mut self.pending.data).is_err() {
            return out;
        }
        self.pending.num_chunks += 1;
        if flags & CHUNKFLAG_VITAL != 0 && flags & CHUNKFLAG_RESEND == 0 {
            self.buffer.push_back(ResendEntry {
                sequence: sequence as u16,
                flags,
                data: data.to_vec(),
                first_send: now,
                last_send: now,
            });
        }
        out
    }

    pub fn queue_vital(&mut self, now: u64, data: &[u8]) -> Vec<Vec<u8>> {
        if matches!(self.state, ConnState::Offline | ConnState::Error) {
            return Vec::new();
        }
        self.sequence = (self.sequence + 1) % NET_MAX_SEQUENCE;
        let seq = self.sequence;
        self.queue_chunk(now, CHUNKFLAG_VITAL, data, seq)
    }

    pub fn queue_nonvital(&mut self, now: u64, data: &[u8]) -> Vec<Vec<u8>> {
        let seq = self.sequence;
        self.queue_chunk(now, 0, data, seq)
    }

    fn resend_one(&mut self, now: u64, index: usize) -> Vec<Vec<u8>> {
        let Some(entry) = self.buffer.get(index).cloned() else {
            return Vec::new();
        };
        let out = self.queue_chunk(
            now,
            entry.flags | CHUNKFLAG_RESEND,
            &entry.data,
            entry.sequence as i32,
        );
        if let Some(entry) = self.buffer.get_mut(index) {
            entry.last_send = now;
        }
        out
    }

    fn resend_all(&mut self, now: u64) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let entries: Vec<(usize, u16, u8, Vec<u8>)> = self
            .buffer
            .iter()
            .enumerate()
            .map(|(i, e)| (i, e.sequence, e.flags, e.data.clone()))
            .collect();
        for (index, sequence, flags, data) in entries {
            let mut packets = self.queue_chunk(
                now,
                flags | CHUNKFLAG_RESEND,
                &data,
                sequence as i32,
            );
            out.append(&mut packets);
            if let Some(entry) = self.buffer.get_mut(index) {
                entry.last_send = now;
            }
        }
        out
    }

    fn handle_resend(&mut self, now: u64) -> Vec<Vec<u8>> {
        if !self.resend_requested {
            return Vec::new();
        }
        if now.saturating_sub(self.last_resend) < RESEND_REQUEST_INTERVAL_MS {
            return Vec::new();
        }
        self.resend_requested = false;
        self.last_resend = now;
        self.resend_all(now)
    }

    fn ack_chunks(&mut self, ack: i32) {
        while let Some(front) = self.buffer.front() {
            if packet::is_acked(front.sequence as i32, ack) {
                self.buffer.pop_front();
            } else {
                break;
            }
        }
    }

    pub fn feed(&mut self, now: u64, packet: &Packet) -> FeedResult {
        let mut result = FeedResult::default();
        if matches!(self.state, ConnState::Offline | ConnState::Error) {
            return result;
        }

        let mut data: &[u8] = &packet.data;
        if self.security_token != TOKEN_UNKNOWN && self.security_token != TOKEN_UNSUPPORTED {
            if data.len() < 4 {
                return result;
            }
            let split = data.len() - 4;
            let got = i32::from_be_bytes([data[split], data[split + 1], data[split + 2], data[split + 3]]);
            if got != self.security_token {
                return result;
            }
            data = &data[..split];
        }

        let ack = packet.ack as i32;
        if self.sequence >= self.peer_ack {
            if ack < self.peer_ack || ack > self.sequence {
                return result;
            }
        } else if ack < self.peer_ack && ack > self.sequence {
            return result;
        }
        self.peer_ack = ack;

        if packet.flags & PACKETFLAG_RESEND != 0 {
            self.resend_requested = true;
        }
        let mut queued = self.handle_resend(now);
        result.packets.append(&mut queued);

        if packet.flags & PACKETFLAG_CONTROL != 0 {
            let Some(&ctrl) = data.first() else {
                return result;
            };
            if ctrl == CTRL_CLOSE {
                self.state = ConnState::Error;
                self.remote_closed = true;
                if data.len() > 1 {
                    let bytes = &data[1..];
                    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
                    let raw = &bytes[..end];
                    self.error = match std::str::from_utf8(raw) {
                        Ok(text) => text
                            .chars()
                            .map(|c| if (c as u32) < 32 { ' ' } else { c })
                            .collect(),
                        Err(_) => "(Invalid error message)".to_string(),
                    };
                } else {
                    self.error.clear();
                }
                return result;
            }
            if self.state == ConnState::Connect && ctrl == CTRL_CONNECTACCEPT {
                if self.security_token == TOKEN_UNKNOWN
                    && data.len() >= 9
                    && &data[1..5] == b"TKEN"
                {
                    self.security_token = i32::from_be_bytes([data[5], data[6], data[7], data[8]]);
                } else {
                    self.security_token = TOKEN_UNSUPPORTED;
                }
                let accept = self.send_control(now, CTRL_ACCEPT, &[]);
                result.packets.push(accept);
                self.last_recv = now;
                self.state = ConnState::Online;
            }
        }

        result.accepted = true;
        if self.state == ConnState::Online {
            self.last_recv = now;
            self.ack_chunks(ack);
            if packet.flags & PACKETFLAG_CONTROL == 0 {
                if let Ok(chunks) = packet::decode_chunks(data, packet.num_chunks) {
                    for chunk in chunks {
                        if chunk.flags & CHUNKFLAG_VITAL != 0 {
                            let expected = (self.ack + 1) % NET_MAX_SEQUENCE;
                            if chunk.sequence as i32 == expected {
                                self.ack = chunk.sequence as i32;
                            } else if packet::is_acked(chunk.sequence as i32, self.ack) {
                                continue;
                            } else {
                                self.pending.packet_flags |= PACKETFLAG_RESEND;
                                continue;
                            }
                        }
                        result.chunks.push(chunk);
                    }
                }
            }
        }
        result
    }

    pub fn update(&mut self, now: u64) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        if matches!(self.state, ConnState::Offline | ConnState::Error) {
            return out;
        }
        self.timed_out = false;

        let mut queued = self.handle_resend(now);
        out.append(&mut queued);

        if self.state != ConnState::Connect && now.saturating_sub(self.last_recv) > CONN_TIMEOUT_MS {
            self.state = ConnState::Error;
            self.error = "Timeout".to_string();
            self.timed_out = true;
            return out;
        }

        if let Some(front) = self.buffer.front() {
            if now.saturating_sub(front.first_send) > CONN_TIMEOUT_MS {
                self.state = ConnState::Error;
                self.error = "Too weak connection (not acked for 10 seconds)".to_string();
                self.timed_out = true;
                return out;
            }
            if now.saturating_sub(front.last_send) > RESEND_INTERVAL_MS {
                let mut packets = self.resend_one(now, 0);
                out.append(&mut packets);
            }
        }

        match self.state {
            ConnState::Online => {
                if now.saturating_sub(self.last_send) > FLUSH_INTERVAL_MS {
                    if let Some(raw) = self.flush(now) {
                        out.push(raw);
                    }
                }
                if self.state == ConnState::Online
                    && now.saturating_sub(self.last_send) > KEEPALIVE_INTERVAL_MS
                {
                    let keepalive = self.send_control(now, CTRL_KEEPALIVE, &[]);
                    out.push(keepalive);
                }
            }
            ConnState::Connect => {
                if now.saturating_sub(self.last_send) > CONNECT_INTERVAL_MS {
                    let mut connect = self.send_connect(now);
                    out.append(&mut connect);
                }
            }
            _ => {}
        }
        out
    }
}

impl Default for Connection {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet::{
        encode_chunk, control, pack, unpack, PACKETFLAG_CONTROL,
    };

    fn server_control(ctrl: u8, extra: &[u8], ack: u16, token: i32) -> Packet {
        let raw = control(ctrl, extra, ack, token);
        unpack(&raw).unwrap()
    }

    fn server_chunks(flags: u8, ack: u16, chunks: &[(u8, u16, &[u8])], token: i32) -> Packet {
        let mut data = Vec::new();
        for (cflags, seq, payload) in chunks {
            encode_chunk(*cflags, *seq, payload, &mut data).unwrap();
        }
        let packet = Packet {
            flags,
            ack,
            num_chunks: chunks.len() as u8,
            data,
        };
        let raw = pack(&packet, token).unwrap();
        unpack(&raw).unwrap()
    }

    fn connect_accept(token: i32) -> Packet {
        if token == TOKEN_UNSUPPORTED {
            server_control(CTRL_CONNECTACCEPT, &[], 0, TOKEN_UNSUPPORTED)
        } else {
            let mut extra = b"TKEN".to_vec();
            extra.extend_from_slice(&token.to_be_bytes());
            server_control(CTRL_CONNECTACCEPT, &extra, 0, token)
        }
    }

    fn online(token: i32) -> Connection {
        let mut c = Connection::new();
        c.connect(1000);
        let r = c.feed(1050, &connect_accept(token));
        assert!(r.accepted);
        assert_eq!(c.state(), ConnState::Online);
        c
    }

    #[test]
    fn connect_token() {
        let mut c = Connection::new();
        let out = c.connect(1000);
        assert_eq!(out.len(), 1);
        let p = unpack(&out[0]).unwrap();
        assert_eq!(p.flags, PACKETFLAG_CONTROL);
        assert_eq!(p.ack, 0);
        assert_eq!(
            p.data,
            vec![CTRL_CONNECT, b'T', b'K', b'E', b'N', 0xff, 0xff, 0xff, 0xff]
        );
        assert_eq!(c.state(), ConnState::Connect);
        assert_eq!(c.security_token(), TOKEN_UNKNOWN);
        assert_eq!(c.sequence(), 0);
    }

    #[test]
    fn vital_sequence() {
        let token = 0xdeadbeefu32 as i32;
        let mut c = Connection::new();
        c.connect(1000);
        let r = c.feed(1050, &connect_accept(token));
        assert!(r.accepted && r.chunks.is_empty());
        assert_eq!(c.state(), ConnState::Online);
        assert_eq!(c.security_token(), token);
        assert_eq!(r.packets.len(), 1);
        let accept = unpack(&r.packets[0]).unwrap();
        assert_eq!(accept.flags, PACKETFLAG_CONTROL);
        assert_eq!(
            accept.data,
            vec![CTRL_ACCEPT, 0xde, 0xad, 0xbe, 0xef]
        );

        let r = c.feed(1100, &server_chunks(0, 0, &[(CHUNKFLAG_VITAL, 1, b"one")], token));
        assert!(r.accepted);
        assert_eq!(r.chunks.len(), 1);
        assert_eq!(r.chunks[0].sequence, 1);
        assert_eq!(r.chunks[0].data, b"one");
        assert_eq!(c.ack(), 1);

        let r = c.feed(1120, &server_chunks(0, 0, &[(CHUNKFLAG_VITAL, 2, b"two")], token));
        assert_eq!(r.chunks.len(), 1);
        assert_eq!(c.ack(), 2);

        let r = c.feed(1140, &server_chunks(0, 0, &[(CHUNKFLAG_VITAL, 2, b"dup")], token));
        assert!(r.accepted);
        assert!(r.chunks.is_empty());
        assert_eq!(c.ack(), 2);

        let r = c.feed(1160, &server_chunks(0, 0, &[(CHUNKFLAG_VITAL, 4, b"four")], token));
        assert!(r.chunks.is_empty());
        assert_eq!(c.ack(), 2);
        assert!(c.has_pending());
        let resend_signal = unpack(&c.flush(1170).expect("resend packet")).unwrap();
        assert_eq!(resend_signal.flags, PACKETFLAG_RESEND);
        assert_eq!(resend_signal.num_chunks, 0);

        let r = c.feed(1180, &server_chunks(0, 0, &[(CHUNKFLAG_VITAL, 3, b"three")], token));
        assert_eq!(r.chunks.len(), 1);
        assert_eq!(r.chunks[0].data, b"three");
        assert_eq!(c.ack(), 3);

        let r = c.feed(1200, &server_chunks(0, 0, &[(CHUNKFLAG_VITAL, 4, b"four")], 0x12345678));
        assert!(!r.accepted);
        assert_eq!(c.ack(), 3);

        let r = c.feed(1220, &server_chunks(0, 0, &[(0, 0, b"ping")], token));
        assert_eq!(r.chunks.len(), 1);
        assert_eq!(r.chunks[0].data, b"ping");
    }

    #[test]
    fn tokenless_handshake() {
        let mut c = online(TOKEN_UNSUPPORTED);
        assert_eq!(c.security_token(), TOKEN_UNSUPPORTED);

        let queued = c.queue_vital(1100, b"v");
        assert!(queued.is_empty());
        let raw = c.flush(1100).unwrap();
        let p = unpack(&raw).unwrap();
        assert_eq!(p.flags & PACKETFLAG_CONTROL, 0);
        let mut expected = Vec::new();
        encode_chunk(CHUNKFLAG_VITAL, 1, b"v", &mut expected).unwrap();
        assert_eq!(p.data, expected);

        c.queue_nonvital(1120, b"nv");
        let raw = c.flush(1120).unwrap();
        let p = unpack(&raw).unwrap();
        let mut expected = Vec::new();
        encode_chunk(0, 0, b"nv", &mut expected).unwrap();
        assert_eq!(p.data, expected);
    }

    #[test]
    fn resend_rate_limit() {
        let token = 0x01020304;
        let mut c = online(token);
        c.queue_vital(2000, b"vitalA");
        let sent = unpack(&c.flush(2000).unwrap()).unwrap();
        assert_eq!(c.sequence(), 1);

        let req = server_chunks(PACKETFLAG_RESEND, 0, &[], token);
        let r = c.feed(2100, &req);
        assert!(r.accepted);
        assert!(r.chunks.is_empty());
        assert!(r.packets.is_empty());
        assert!(c.has_pending());
        let resent = unpack(&c.flush(2110).unwrap()).unwrap();
        let chunks = packet::decode_chunks(&resent.data, resent.num_chunks).unwrap();
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].flags, CHUNKFLAG_VITAL | CHUNKFLAG_RESEND);
        assert_eq!(chunks[0].sequence, 1);
        assert_eq!(chunks[0].data, b"vitalA");
        assert_eq!(sent.ack, 0);

        let r = c.feed(2150, &req);
        assert!(r.accepted);
        assert!(!c.has_pending());
        let _ = c.update(2210);
        assert!(c.has_pending() || !c.update(2210).is_empty());

        let r = c.feed(2300, &server_control(CTRL_KEEPALIVE, &[], 1, token));
        assert!(r.accepted);
        assert_eq!(c.peer_ack(), 1);
        assert_eq!(c.unacked_count(), 0);
    }

    #[test]
    fn invalid_ack() {
        let token = 0x11112222;
        let mut c = online(token);
        let r = c.feed(1100, &server_control(CTRL_KEEPALIVE, &[], 1, token));
        assert!(!r.accepted);
        assert_eq!(c.peer_ack(), 0);
        assert_eq!(c.state(), ConnState::Online);

        c.queue_vital(1200, b"x");
        c.flush(1200);
        let r = c.feed(1300, &server_control(CTRL_KEEPALIVE, &[], 1, token));
        assert!(r.accepted);
        assert_eq!(c.peer_ack(), 1);
        assert_eq!(c.unacked_count(), 0);
        let r = c.feed(1310, &server_control(CTRL_KEEPALIVE, &[], 0, token));
        assert!(!r.accepted);
        assert_eq!(c.peer_ack(), 1);
    }

    #[test]
    fn resend_timeout() {
        let token = 0x0a0b0c0d;
        let mut c = online(token);
        c.queue_vital(2000, b"vitalB");
        c.flush(2000);

        assert!(c.update(2950).is_empty());
        let out = c.update(3001);
        assert_eq!(out.len(), 1);
        let resent = unpack(&out[0]).unwrap();
        let chunks = packet::decode_chunks(&resent.data, resent.num_chunks).unwrap();
        assert_eq!(chunks[0].flags, CHUNKFLAG_VITAL | CHUNKFLAG_RESEND);
        assert_eq!(chunks[0].sequence, 1);
        assert_eq!(c.unacked_count(), 1);

        assert!(c
            .feed(3500, &server_control(CTRL_KEEPALIVE, &[], 0, token))
            .accepted);
        let _ = c.update(12001);
        assert_eq!(c.state(), ConnState::Error);
        assert!(c.error().contains("Too weak connection"), "error={}", c.error());
        assert!(c.timed_out());
        assert!(c.disconnect(12010, Some("finished")).is_empty());
        assert_eq!(c.state(), ConnState::Offline);
    }

    #[test]
    fn idle_timeout() {
        let token = 0x0e0f1011;
        let mut c = online(token);
        let _ = c.update(11049);
        assert_eq!(c.state(), ConnState::Online);
        let out = c.update(11051);
        assert_eq!(c.state(), ConnState::Error);
        assert_eq!(c.error(), "Timeout");
        assert!(c.timed_out());
        assert!(out.is_empty());
        assert!(c.update(20000).is_empty());
        assert_eq!(c.state(), ConnState::Error);
    }

    #[test]
    fn keepalive_and_retry() {
        let token = 0x12131415;
        let mut c = online(token);
        assert!(c.update(1550).is_empty());
        assert!(c.update(1551).is_empty());
        let out = c.update(2051);
        assert_eq!(out.len(), 1);
        let p = unpack(&out[0]).unwrap();
        assert_eq!(p.flags, PACKETFLAG_CONTROL);
        assert_eq!(p.data[0], CTRL_KEEPALIVE);
        assert_eq!(&p.data[1..], &token.to_be_bytes());

        let mut c = Connection::new();
        c.connect(1000);
        assert!(c.update(1500).is_empty());
        let out = c.update(1501);
        assert_eq!(out.len(), 1);
        let p = unpack(&out[0]).unwrap();
        assert_eq!(p.data, vec![CTRL_CONNECT, b'T', b'K', b'E', b'N', 0xff, 0xff, 0xff, 0xff]);
        assert_eq!(c.state(), ConnState::Connect);
    }

    #[test]
    fn close_handshake() {
        let mut c = online(TOKEN_UNSUPPORTED);
        let out = c.disconnect(2000, Some("bye"));
        assert_eq!(out.len(), 1);
        let p = unpack(&out[0]).unwrap();
        assert_eq!(p.flags, PACKETFLAG_CONTROL);
        assert_eq!(p.data, vec![CTRL_CLOSE, b'b', b'y', b'e', 0]);
        assert_eq!(c.state(), ConnState::Offline);
        assert_eq!(c.error(), "bye");
        assert!(c.disconnect(2010, Some("again")).is_empty());

        let mut c = online(TOKEN_UNSUPPORTED);
        let close = server_control(CTRL_CLOSE, b"kicked\0", 0, TOKEN_UNSUPPORTED);
        let r = c.feed(1200, &close);
        assert!(!r.accepted);
        assert_eq!(c.state(), ConnState::Error);
        assert_eq!(c.error(), "kicked");
    }

    #[test]
    fn flush_full_packet() {
        let mut c = online(TOKEN_UNSUPPORTED);
        let big = vec![0u8; 1023];
        let mut packets = Vec::new();
        for _ in 0..2 {
            packets.append(&mut c.queue_vital(3000, &big));
            packets.extend(c.flush(3000));
        }
        assert_eq!(packets.len(), 2);
        for raw in &packets {
            let p = unpack(raw).unwrap();
            assert_eq!(p.num_chunks, 1);
        }
        assert_eq!(c.unacked_count(), 2);
        assert_eq!(c.sequence(), 2);
    }
}
