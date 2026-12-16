use std::sync::OnceLock;

const EOF_SYMBOL: usize = 256;
const MAX_SYMBOLS: usize = 257;
const MAX_NODES: usize = MAX_SYMBOLS * 2 - 1;
const NO_LEAF: u16 = 0xffff;

const FREQ_TABLE: [u32; MAX_SYMBOLS] = [
    1 << 30, 4545, 2657, 431, 1950, 919, 444, 482, 2244, 617, 838, 542, 715, 1814, 304, 240, 754, 212, 647, 186,
    283, 131, 146, 166, 543, 164, 167, 136, 179, 859, 363, 113, 157, 154, 204, 108, 137, 180, 202, 176,
    872, 404, 168, 134, 151, 111, 113, 109, 120, 126, 129, 100, 41, 20, 16, 22, 18, 18, 17, 19,
    16, 37, 13, 21, 362, 166, 99, 78, 95, 88, 81, 70, 83, 284, 91, 187, 77, 68, 52, 68,
    59, 66, 61, 638, 71, 157, 50, 46, 69, 43, 11, 24, 13, 19, 10, 12, 12, 20, 14, 9,
    20, 20, 10, 10, 15, 15, 12, 12, 7, 19, 15, 14, 13, 18, 35, 19, 17, 14, 8, 5,
    15, 17, 9, 15, 14, 18, 8, 10, 2173, 134, 157, 68, 188, 60, 170, 60, 194, 62, 175, 71,
    148, 67, 167, 78, 211, 67, 156, 69, 1674, 90, 174, 53, 147, 89, 181, 51, 174, 63, 163, 80,
    167, 94, 128, 122, 223, 153, 218, 77, 200, 110, 190, 73, 174, 69, 145, 66, 277, 143, 141, 60,
    136, 53, 180, 57, 142, 57, 158, 61, 166, 112, 152, 92, 26, 22, 21, 28, 20, 26, 30, 21,
    32, 27, 20, 17, 23, 21, 30, 22, 22, 21, 27, 25, 17, 27, 23, 18, 39, 26, 15, 21,
    12, 18, 18, 27, 20, 18, 15, 19, 11, 17, 33, 12, 18, 15, 19, 18, 16, 26, 17, 18,
    9, 10, 25, 22, 22, 17, 20, 16, 6, 16, 15, 20, 14, 18, 24, 335, 1,
];

#[derive(Clone, Copy)]
struct Node {
    bits: u32,
    num_bits: u32,
    leaves: [u16; 2],
    symbol: u16,
}

struct Tree {
    nodes: Vec<Node>,
    root: usize,
}

fn set_bits(nodes: &mut [Node], index: usize, bits: u32, depth: u32) {
    let leaves = nodes[index].leaves;
    if leaves[1] != NO_LEAF {
        set_bits(nodes, leaves[1] as usize, bits | (1u32 << depth), depth + 1);
    }
    if leaves[0] != NO_LEAF {
        set_bits(nodes, leaves[0] as usize, bits, depth + 1);
    }
    if nodes[index].num_bits != 0 {
        nodes[index].bits = bits;
        nodes[index].num_bits = depth;
    }
}

fn build_tree() -> Tree {
    let mut nodes = vec![
        Node {
            bits: 0,
            num_bits: 0xffff_ffff,
            leaves: [NO_LEAF, NO_LEAF],
            symbol: 0,
        };
        MAX_NODES
    ];
    for (i, node) in nodes.iter_mut().enumerate().take(MAX_SYMBOLS) {
        node.symbol = i as u16;
    }

    let mut left: Vec<(u32, u16)> = FREQ_TABLE
        .iter()
        .enumerate()
        .map(|(i, &freq)| (freq, i as u16))
        .collect();
    let mut num_nodes = MAX_SYMBOLS;
    let mut num_left = MAX_SYMBOLS;
    while num_left > 1 {
        left[..num_left].sort_by(|a, b| b.0.cmp(&a.0));
        let new_id = num_nodes;
        nodes[new_id].num_bits = 0;
        nodes[new_id].leaves[0] = left[num_left - 1].1;
        nodes[new_id].leaves[1] = left[num_left - 2].1;
        let sum = left[num_left - 1].0.wrapping_add(left[num_left - 2].0);
        left[num_left - 2] = (sum, new_id as u16);
        num_nodes += 1;
        num_left -= 1;
    }
    let root = num_nodes - 1;
    set_bits(&mut nodes, root, 0, 0);
    Tree { nodes, root }
}

fn tree() -> &'static Tree {
    static TREE: OnceLock<Tree> = OnceLock::new();
    TREE.get_or_init(build_tree)
}

pub fn compress(input: &[u8]) -> Vec<u8> {
    let tree = tree();
    let mut out = Vec::new();
    let mut acc: u64 = 0;
    let mut nbits: u32 = 0;
    for symbol in input.iter().map(|&b| b as usize).chain(std::iter::once(EOF_SYMBOL)) {
        let node = &tree.nodes[symbol];
        acc |= (node.bits as u64) << nbits;
        nbits += node.num_bits;
        while nbits >= 8 {
            out.push((acc & 0xff) as u8);
            acc >>= 8;
            nbits -= 8;
        }
    }
    if nbits > 0 {
        out.push((acc & 0xff) as u8);
    }
    out
}

pub fn decompress(input: &[u8], max_output: usize) -> Option<Vec<u8>> {
    let tree = tree();
    let total_bits = input.len() * 8;
    let mut bit_pos = 0usize;
    let mut out = Vec::new();
    loop {
        let mut node = tree.root;
        while node >= MAX_SYMBOLS {
            if bit_pos >= total_bits {
                return None;
            }
            let bit = ((input[bit_pos / 8] >> (bit_pos % 8)) & 1) as usize;
            bit_pos += 1;
            node = tree.nodes[node].leaves[bit] as usize;
            if node == NO_LEAF as usize {
                return None;
            }
        }
        if node == EOF_SYMBOL {
            break;
        }
        if out.len() >= max_output {
            return None;
        }
        out.push(node as u8);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn reference_vectors() {
        assert_eq!(hex(&compress(b"")), "8a1b");
        assert_eq!(hex(&compress(b"A")), "bc1537");
        assert_eq!(hex(&compress(b"AB")), "bcb552dc00");
        assert_eq!(
            hex(&compress(b"hello world")),
            "ae95135c0957c216b156dcda2238b9129ca8b801"
        );
    }

    #[test]
    fn all_bytes() {
        let input: Vec<u8> = (0..=255).collect();
        let packed = compress(&input);
        assert_eq!(decompress(&packed, 1024), Some(input));
        let zeros = vec![0u8; 100];
        assert!(compress(&zeros).len() < zeros.len());
        assert_eq!(decompress(&compress(&zeros), 1024), Some(zeros));
    }

    #[test]
    fn empty_and_repeated_bytes() {
        assert_eq!(decompress(&compress(b""), 16), Some(Vec::new()));
        let input = vec![b'x'; 1000];
        assert_eq!(decompress(&compress(&input), 1000), Some(input));
    }

    #[test]
    fn decode_limits() {
        assert_eq!(decompress(&[], 100), None);
        assert_eq!(decompress(&[0x00, 0x00], 100), None);
        let packed = compress(b"hello world");
        assert_eq!(decompress(&packed, 5), None);
        for cut in 1..packed.len() {
            assert_eq!(decompress(&packed[..cut], 100), None, "cut {cut}");
        }
    }
}
