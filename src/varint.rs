pub fn pack(mut value: i32, out: &mut Vec<u8>) {
    let mut first = 0u8;
    if value < 0 {
        first |= 0x40;
        value = !value;
    }
    first |= (value & 0x3f) as u8;
    value >>= 6;
    if value == 0 {
        out.push(first);
        return;
    }
    out.push(first | 0x80);
    while value != 0 {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
    }
}

pub fn unpack(data: &[u8]) -> Option<(i32, usize)> {
    const MASKS: [i32; 4] = [0x7f, 0x7f, 0x7f, 0x0f];
    const SHIFTS: [u32; 4] = [6, 13, 20, 27];

    let first = *data.first()?;
    let sign = (first >> 6) & 1;
    let mut value = (first & 0x3f) as i32;
    let mut used = 1usize;
    let mut prev = first;
    for i in 0..MASKS.len() {
        if prev & 0x80 == 0 {
            break;
        }
        let byte = *data.get(used)?;
        used += 1;
        value |= ((byte as i32) & MASKS[i]) << SHIFTS[i];
        prev = byte;
    }
    value ^= -(sign as i32);
    Some((value, used))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packed(value: i32) -> Vec<u8> {
        let mut out = Vec::new();
        pack(value, &mut out);
        out
    }

    #[test]
    fn known_vectors() {
        assert_eq!(packed(0), vec![0x00]);
        assert_eq!(packed(1), vec![0x01]);
        assert_eq!(packed(-1), vec![0x40]);
        assert_eq!(packed(63), vec![0x3f]);
        assert_eq!(packed(-64), vec![0x7f]);
        assert_eq!(packed(64), vec![0x80, 0x01]);
    }

    #[test]
    fn integer_bounds() {
        for value in [
            i32::MIN,
            i32::MAX,
            -1000,
            1000,
            -123456789,
            123456789,
            -65,
            65,
            8191,
            -8192,
            0x1f_ffff,
            -0x20_0000,
        ] {
            let bytes = packed(value);
            assert!(bytes.len() <= 5, "value {value} packed to {} bytes", bytes.len());
            assert_eq!(unpack(&bytes), Some((value, bytes.len())));
        }
    }

    #[test]
    fn truncated_input() {
        assert_eq!(unpack(&[]), None);
        assert_eq!(unpack(&[0x80]), None);
        assert_eq!(unpack(&[0x80, 0x80]), None);
        assert_eq!(unpack(&[0x80, 0x80, 0x80]), None);
        assert_eq!(unpack(&[0x80, 0x80, 0x80, 0x80]), None);
    }

    #[test]
    fn bytes_consumed() {
        let mut bytes = packed(-123456789);
        bytes.extend_from_slice(&[0xaa, 0xbb]);
        let (value, used) = unpack(&bytes).unwrap();
        assert_eq!(value, -123456789);
        assert_eq!(used, bytes.len() - 2);
    }
}
