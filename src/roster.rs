use crate::messages::{Reader, NETMSG_SNAP, NETMSG_SNAPEMPTY, NETMSG_SNAPSINGLE};
use std::collections::{BTreeMap, VecDeque};

const SIZES: [usize; 21] = [
    0, 10, 6, 5, 4, 3, 8, 4, 15, 22, 5, 17, 3, 2, 2, 2, 2, 3, 3, 3, 3,
];
const PLAYER: i32 = 10;
const CLIENT: i32 = 11;

#[derive(Clone, Default)]
pub struct Frame {
    pub tick: i32,
    names: BTreeMap<i32, [i32; 4]>,
    players: BTreeMap<i32, [i32; 3]>,
}

impl Frame {
    pub fn contains(&self, id: i32) -> bool {
        self.names.contains_key(&id)
    }

    pub fn name(&self, id: i32) -> Option<String> {
        let bytes: Vec<_> = self
            .names
            .get(&id)?
            .iter()
            .flat_map(|word| word.to_be_bytes())
            .map(|byte| byte.wrapping_sub(128))
            .take(15)
            .take_while(|&byte| byte != 0)
            .collect();
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    pub fn ids(&self) -> impl Iterator<Item = i32> + '_ {
        self.names.keys().copied()
    }

    pub fn spectator(&self) -> bool {
        self.players.values().any(|p| p[0] == 1 && p[2] == -1)
    }

    fn apply(&mut self, data: &[u8]) -> Option<()> {
        let mut r = Reader::new(data);
        let removed = usize::try_from(r.int()?).ok()?;
        let updates = usize::try_from(r.int()?).ok()?;
        r.int()?;
        for _ in 0..removed {
            let key = r.int()?;
            let id = key & 0xffff;
            match key >> 16 {
                PLAYER => {
                    self.players.remove(&id);
                }
                CLIENT => {
                    self.names.remove(&id);
                }
                _ => {}
            }
        }
        for _ in 0..updates {
            let kind = r.int()?;
            let id = r.int()?;
            let size = match SIZES.get(kind as usize) {
                None | Some(0) => usize::try_from(r.int()?).ok()?,
                Some(&n) => n,
            };
            let fields: &mut [i32] = match kind {
                PLAYER => self.players.entry(id).or_default(),
                CLIENT => self.names.entry(id).or_default(),
                _ => &mut [],
            };
            for i in 0..size {
                let diff = r.int()?;
                if let Some(field) = fields.get_mut(i) {
                    *field = field.wrapping_add(diff);
                }
            }
        }
        Some(())
    }
}

#[derive(Default)]
pub struct Roster {
    frames: VecDeque<Frame>,
    tick: i32,
    parts: Vec<Option<Vec<u8>>>,
}

impl Roster {
    pub fn current(&self) -> Option<&Frame> {
        self.frames.back()
    }

    pub fn read(&mut self, data: &[u8]) -> Option<Frame> {
        let mut r = Reader::new(data);
        let kind = r.int()? >> 1;
        let tick = r.int()?;
        if self.current().is_some_and(|f| tick <= f.tick) || tick < self.tick {
            return None;
        }
        let base = tick.checked_sub(r.int()?)?;
        let bytes = match kind {
            NETMSG_SNAPEMPTY => Vec::new(),
            NETMSG_SNAP | NETMSG_SNAPSINGLE => {
                let (count, index) = if kind == NETMSG_SNAP {
                    (r.int()?, r.int()?)
                } else {
                    (1, 0)
                };
                if !(1..=64).contains(&count) || !(0..count).contains(&index) {
                    return None;
                }
                r.int()?;
                let size = usize::try_from(r.int()?).ok()?;
                let part = r.raw(size)?;
                if tick != self.tick || self.parts.len() != count as usize {
                    self.tick = tick;
                    self.parts = vec![None; count as usize];
                }
                self.parts[index as usize] = Some(part.to_vec());
                if self.parts.iter().any(Option::is_none) {
                    return None;
                }
                self.parts.drain(..).flatten().flatten().collect()
            }
            _ => return None,
        };
        let mut frame = if base < 0 {
            Frame::default()
        } else {
            self.frames.iter().rev().find(|f| f.tick == base)?.clone()
        };
        frame.tick = tick;
        if !bytes.is_empty() {
            frame.apply(&bytes)?;
        }
        Some(frame)
    }

    pub fn push(&mut self, frame: Frame) {
        if self.frames.len() == 64 {
            self.frames.pop_front();
        }
        self.frames.push_back(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::varint::pack;

    #[test]
    fn multipart_snapshot() {
        let mut roster = Roster::default();
        let mut delta = vec![0, 2, 0, 10, 3, 1, 3, 64, 0, 0, 11, 3];
        pack(i32::from_be_bytes([0xc1, 0x80, 0x80, 0x80]), &mut delta);
        delta.extend([0; 16]);
        for index in [1, 0] {
            let part = if index == 0 {
                &delta[..14]
            } else {
                &delta[14..]
            };
            let mut data = vec![11, 9, 10, 2, index, 0, part.len() as u8];
            data.extend(part);
            let frame = roster.read(&data);
            if index == 1 {
                assert!(frame.is_none());
            } else {
                let frame = frame.unwrap();
                assert_eq!(frame.name(3).as_deref(), Some("A"));
                assert!(frame.spectator());
                roster.push(frame);
            }
        }
        let mut delta = vec![1, 0, 0];
        pack((CLIENT << 16) | 3, &mut delta);
        let mut next = vec![15, 10, 1, 0, delta.len() as u8];
        next.extend(delta);
        assert!(!roster.read(&next).unwrap().contains(3));
        assert!(roster.read(&[13, 11, 2]).unwrap().contains(3));
        assert!(roster.read(&[13, 11, 1]).is_none());
    }
}
