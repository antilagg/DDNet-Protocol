use crate::huffman;

pub const NET_MAX_PACKETSIZE: usize = 1400;
pub const NET_MAX_CHUNK_SIZE: usize = 1023;
pub const NET_MAX_SEQUENCE: i32 = 1024;
pub const NET_MAX_PACKET_CHUNKS: usize = 255;
pub const NET_PACKET_HEADER_SIZE: usize = 3;

#[allow(dead_code)]
pub const PACKETFLAG_UNUSED: u8 = 1 << 0;
#[allow(dead_code)]
pub const PACKETFLAG_TOKEN: u8 = 1 << 1;
pub const PACKETFLAG_CONTROL: u8 = 1 << 2;
#[allow(dead_code)]
pub const PACKETFLAG_CONNLESS: u8 = 1 << 3;
pub const PACKETFLAG_RESEND: u8 = 1 << 4;
pub const PACKETFLAG_COMPRESSION: u8 = 1 << 5;

pub const CHUNKFLAG_VITAL: u8 = 1 << 0;
pub const CHUNKFLAG_RESEND: u8 = 1 << 1;

pub const TOKEN_UNKNOWN: i32 = -1;
pub const TOKEN_UNSUPPORTED: i32 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketError {
    Invalid,
    TooLarge,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub flags: u8,
    pub ack: u16,
    pub num_chunks: u8,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub flags: u8,
    pub sequence: u16,
    pub data: Vec<u8>,
}

pub fn is_acked(seq: i32, ack: i32) -> bool {
    let bottom = ack - NET_MAX_SEQUENCE / 2;
    if bottom < 0 {
        if seq <= ack {
            return true;
        }
        if seq >= bottom + NET_MAX_SEQUENCE {
            return true;
        }
    } else if seq <= ack && seq >= bottom {
        return true;
    }
    false
}

pub fn encode_chunk(
    flags: u8,
    sequence: u16,
    data: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), PacketError> {
    if data.len() > NET_MAX_CHUNK_SIZE || sequence >= NET_MAX_SEQUENCE as u16 {
        return Err(PacketError::TooLarge);
    }
    let flags = flags & 3;
    let size = data.len() as u16;
    let b0 = ((flags & 3) << 6) | (((size >> 4) & 0x3f) as u8);
    let mut b1 = (size & 0x0f) as u8;
    if flags & CHUNKFLAG_VITAL != 0 {
        b1 |= ((sequence >> 2) & 0xf0) as u8;
        out.push(b0);
        out.push(b1);
        out.push((sequence & 0xff) as u8);
    } else {
        out.push(b0);
        out.push(b1);
    }
    out.extend_from_slice(data);
    Ok(())
}

pub fn decode_chunks(data: &[u8], num_chunks: u8) -> Result<Vec<Chunk>, PacketError> {
    let mut chunks = Vec::with_capacity(num_chunks as usize);
    let mut pos = 0usize;
    for _ in 0..num_chunks {
        if pos + 2 > data.len() {
            return Err(PacketError::Invalid);
        }
        let b0 = data[pos];
        let b1 = data[pos + 1];
        let flags = b0 >> 6;
        let size = (((b0 & 0x3f) as usize) << 4) | ((b1 & 0x0f) as usize);
        let mut sequence = 0u16;
        let header = if flags & CHUNKFLAG_VITAL != 0 {
            if pos + 3 > data.len() {
                return Err(PacketError::Invalid);
            }
            sequence = (((b1 & 0xf0) as u16) << 2) | data[pos + 2] as u16;
            3
        } else {
            2
        };
        pos += header;
        if pos + size > data.len() {
            return Err(PacketError::Invalid);
        }
        chunks.push(Chunk {
            flags,
            sequence,
            data: data[pos..pos + size].to_vec(),
        });
        pos += size;
    }
    Ok(chunks)
}

pub fn pack(packet: &Packet, token: i32) -> Result<Vec<u8>, PacketError> {
    if packet.flags & !(PACKETFLAG_CONTROL | PACKETFLAG_RESEND) != 0 {
        return Err(PacketError::Invalid);
    }
    if packet.flags & PACKETFLAG_CONTROL != 0 {
        if packet.num_chunks != 0 || packet.data.is_empty() {
            return Err(PacketError::Invalid);
        }
    } else {
        let min_chunks = if packet.flags & PACKETFLAG_RESEND != 0 { 0 } else { 1 };
        if (packet.num_chunks as usize) < min_chunks {
            return Err(PacketError::Invalid);
        }
    }
    if packet.ack >= NET_MAX_SEQUENCE as u16 {
        return Err(PacketError::Invalid);
    }

    let mut payload = packet.data.clone();
    if token != TOKEN_UNSUPPORTED {
        payload.extend_from_slice(&(token as u32).to_be_bytes());
    }
    let mut flags = packet.flags;
    let wire_data = if flags & PACKETFLAG_CONTROL == 0 {
        let compressed = huffman::compress(&payload);
        if !compressed.is_empty() && compressed.len() < payload.len() {
            flags |= PACKETFLAG_COMPRESSION;
            compressed
        } else {
            payload
        }
    } else {
        payload
    };
    if wire_data.len() + NET_PACKET_HEADER_SIZE > NET_MAX_PACKETSIZE {
        return Err(PacketError::TooLarge);
    }
    let mut raw = Vec::with_capacity(NET_PACKET_HEADER_SIZE + wire_data.len());
    raw.push(((flags << 2) & 0xfc) | (((packet.ack >> 8) & 0x3) as u8));
    raw.push((packet.ack & 0xff) as u8);
    raw.push(packet.num_chunks);
    raw.extend_from_slice(&wire_data);
    Ok(raw)
}

pub fn control(msg: u8, extra: &[u8], ack: u16, token: i32) -> Vec<u8> {
    let mut data = Vec::with_capacity(1 + extra.len());
    data.push(msg);
    data.extend_from_slice(extra);
    let packet = Packet {
        flags: PACKETFLAG_CONTROL,
        ack,
        num_chunks: 0,
        data,
    };
    pack(&packet, token).expect("control packet fits")
}

pub fn unpack(raw: &[u8]) -> Option<Packet> {
    if raw.len() < NET_PACKET_HEADER_SIZE || raw.len() > NET_MAX_PACKETSIZE {
        return None;
    }
    let flags = raw[0] >> 2;
    if flags & !(PACKETFLAG_CONTROL | PACKETFLAG_RESEND | PACKETFLAG_COMPRESSION) != 0 {
        return None;
    }
    let ack = (((raw[0] & 0x03) as u16) << 8) | raw[1] as u16;
    if ack >= NET_MAX_SEQUENCE as u16 {
        return None;
    }
    let num_chunks = raw[2];
    let payload = &raw[NET_PACKET_HEADER_SIZE..];
    if flags & PACKETFLAG_CONTROL != 0 {
        if num_chunks != 0 || payload.is_empty() || flags & PACKETFLAG_COMPRESSION != 0 {
            return None;
        }
        return Some(Packet {
            flags,
            ack,
            num_chunks,
            data: payload.to_vec(),
        });
    }
    let min_chunks = if flags & PACKETFLAG_RESEND != 0 { 0 } else { 1 };
    if (num_chunks as usize) < min_chunks {
        return None;
    }
    let data = if flags & PACKETFLAG_COMPRESSION != 0 {
        huffman::decompress(payload, NET_MAX_PACKETSIZE - NET_PACKET_HEADER_SIZE)?
    } else {
        payload.to_vec()
    };
    Some(Packet {
        flags,
        ack,
        num_chunks,
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunked(flags: u8, seq: u16, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        encode_chunk(flags, seq, data, &mut out).unwrap();
        out
    }

    #[test]
    fn control_header() {
        let raw = control(0, &[], 0x2ab, TOKEN_UNSUPPORTED);
        assert_eq!(&raw[..3], &[0x12, 0xab, 0x00]);
        assert_eq!(raw.len(), 4);

        let raw = control(3, &[], 0, 0x12345678);
        assert_eq!(&raw[..3], &[0x10, 0x00, 0x00]);
        assert_eq!(&raw[3..], &[3, 0x12, 0x34, 0x56, 0x78]);

        let raw = control(1, b"TKEN", 0, TOKEN_UNKNOWN);
        assert_eq!(&raw[3..], &[1, b'T', b'K', b'E', b'N', 0xff, 0xff, 0xff, 0xff]);
    }

    #[test]
    fn compressed_packet() {
        let mut data = Vec::new();
        encode_chunk(0, 0, &[0u8; 80], &mut data).unwrap();
        let packet = Packet { flags: 0, ack: 7, num_chunks: 1, data: data.clone() };
        let raw = pack(&packet, TOKEN_UNSUPPORTED).unwrap();
        assert_ne!(raw[0] & 0x80, 0, "COMPRESSION flag should be set: {:02x}", raw[0]);
        assert_eq!(unpack(&raw), Some(Packet { flags: PACKETFLAG_COMPRESSION, ack: 7, num_chunks: 1, data }));

        let mut token_data = Vec::new();
        encode_chunk(0, 0, &[0xff; 32], &mut token_data).unwrap();
        let packet = Packet { flags: 0, ack: 5, num_chunks: 1, data: token_data.clone() };
        let raw = pack(&packet, -1).unwrap();
        let decoded = unpack(&raw).unwrap();
        let mut expected = token_data;
        expected.extend_from_slice(&[0xff; 4]);
        assert_eq!(decoded.data, expected);
        assert_eq!(decoded.ack, 5);

        let raw = pack(&packet, 0x11223344).unwrap();
        let decoded = unpack(&raw).unwrap();
        let mut expected = packet.data.clone();
        expected.extend_from_slice(&[0x11, 0x22, 0x33, 0x44]);
        assert_eq!(decoded.data, expected);
    }

    #[test]
    fn chunk_headers() {
        for (flags, seq, data) in [
            (CHUNKFLAG_VITAL, 0u16, &b"a"[..]),
            (CHUNKFLAG_VITAL, 1, b""),
            (CHUNKFLAG_VITAL | CHUNKFLAG_RESEND, 1023, &[0x5a; 300]),
            (CHUNKFLAG_VITAL, 256, &[0xa5; 1023]),
            (0, 0, b"hello"),
            (CHUNKFLAG_RESEND, 0, b"resend-non-vital"),
        ] {
            let encoded = chunked(flags, seq, data);
            let chunks = decode_chunks(&encoded, 1).unwrap();
            assert_eq!(chunks, vec![Chunk { flags, sequence: seq, data: data.to_vec() }]);
            if flags & CHUNKFLAG_VITAL != 0 {
                assert_eq!(encoded.len(), 3 + data.len());
            } else {
                assert_eq!(encoded.len(), 2 + data.len());
            }
        }
        let mut two = chunked(CHUNKFLAG_VITAL, 5, b"one");
        two.extend_from_slice(&chunked(0, 0, b"two"));
        two.extend_from_slice(b"trailing");
        let chunks = decode_chunks(&two, 2).unwrap();
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[1].data, b"two");
        assert!(decode_chunks(&two, 3).is_err());
        assert!(decode_chunks(&[0x10], 1).is_err());
        let mut too_big = vec![0u8; 3];
        assert!(encode_chunk(0, 0, &[0u8; 1024], &mut too_big).is_err());
    }

    #[test]
    fn invalid_packets() {
        assert!(unpack(&[0, 0]).is_none());
        assert!(unpack(&[0, 0, 0]).is_none());
        let empty_chunks = unpack(&[0, 0, 1]).unwrap();
        assert!(decode_chunks(&empty_chunks.data, empty_chunks.num_chunks).is_err());
        assert!(unpack(&[PACKETFLAG_UNUSED << 2, 0, 1, 0, 0]).is_none());
        assert!(unpack(&[PACKETFLAG_CONNLESS << 2, 0, 0, 0]).is_none());
        assert!(unpack(&[PACKETFLAG_CONTROL << 2, 0, 1, 0]).is_none());
        assert!(unpack(&[PACKETFLAG_CONTROL << 2, 0, 0]).is_none());
        let flags = (PACKETFLAG_CONTROL | PACKETFLAG_COMPRESSION) << 2;
        assert!(unpack(&[flags, 0, 0, 0, 0]).is_none());
        let mut huge = vec![PACKETFLAG_CONTROL << 2, 0, 0, 0];
        huge.resize(NET_MAX_PACKETSIZE + 1, 0);
        assert!(unpack(&huge).is_none());
        let flags = PACKETFLAG_COMPRESSION << 2;
        assert!(unpack(&[flags, 0, 1, 0, 0, 0]).is_none());
    }

    #[test]
    fn ack_window() {
        assert!(is_acked(0, 0));
        assert!(!is_acked(1, 1023));
        assert!(is_acked(1023, 0));
        assert!(is_acked(1023, 511));
        assert!(is_acked(512, 0));
        assert!(is_acked(512, 1023));
        assert!(!is_acked(510, 1023));
        assert!(!is_acked(511, 0));
        assert!(is_acked(10, 10));
        assert!(!is_acked(11, 10));
    }
}
