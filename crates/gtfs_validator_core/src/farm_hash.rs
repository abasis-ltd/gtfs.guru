//! Guava's `Hashing.farmHashFingerprint64()`, FarmHash's `Fingerprint64`.
//!
//! The canonical validator keys a hash map with these fingerprints, so the
//! order of its notices follows from their values.

const K0: u64 = 0xc3a5_c85c_97cb_3127;
const K1: u64 = 0xb492_b66f_be98_f273;
const K2: u64 = 0x9ae1_6a3b_2f90_404f;

pub(crate) fn farm_hash_fingerprint_64(bytes: &[u8]) -> u64 {
    match bytes.len() {
        0..=16 => hash_up_to_16(bytes),
        17..=32 => hash_17_to_32(bytes),
        33..=64 => hash_33_to_64(bytes),
        _ => hash_more_than_64(bytes),
    }
}

fn load_64(bytes: &[u8], at: usize) -> u64 {
    let mut value = [0; 8];
    value.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(value)
}

fn load_32(bytes: &[u8], at: usize) -> u64 {
    let mut value = [0; 4];
    value.copy_from_slice(&bytes[at..at + 4]);
    u64::from(u32::from_le_bytes(value))
}

fn shift_mix(value: u64) -> u64 {
    value ^ (value >> 47)
}

fn hash_16(u: u64, v: u64, mul: u64) -> u64 {
    let a = shift_mix((u ^ v).wrapping_mul(mul));
    shift_mix((v ^ a).wrapping_mul(mul)).wrapping_mul(mul)
}

fn length_multiplier(len: usize) -> u64 {
    K2.wrapping_add(len as u64 * 2)
}

fn hash_up_to_16(bytes: &[u8]) -> u64 {
    let len = bytes.len();
    let mul = length_multiplier(len);
    match len {
        0 => K2,
        1..=3 => {
            let y = u64::from(bytes[0]) + (u64::from(bytes[len / 2]) << 8);
            let z = len as u64 + (u64::from(bytes[len - 1]) << 2);
            shift_mix(y.wrapping_mul(K2) ^ z.wrapping_mul(K0)).wrapping_mul(K2)
        }
        4..=7 => {
            let u = len as u64 + (load_32(bytes, 0) << 3);
            hash_16(u, load_32(bytes, len - 4), mul)
        }
        _ => {
            let a = load_64(bytes, 0).wrapping_add(K2);
            let b = load_64(bytes, len - 8);
            let c = b.rotate_right(37).wrapping_mul(mul).wrapping_add(a);
            let d = a.rotate_right(25).wrapping_add(b).wrapping_mul(mul);
            hash_16(c, d, mul)
        }
    }
}

fn hash_17_to_32(bytes: &[u8]) -> u64 {
    let len = bytes.len();
    let mul = length_multiplier(len);
    let a = load_64(bytes, 0).wrapping_mul(K1);
    let b = load_64(bytes, 8);
    let c = load_64(bytes, len - 8).wrapping_mul(mul);
    let d = load_64(bytes, len - 16).wrapping_mul(K2);
    let (u, v) = mix_ends(a, b, c, d);
    hash_16(u, v, mul)
}

fn hash_33_to_64(bytes: &[u8]) -> u64 {
    let len = bytes.len();
    let mul = length_multiplier(len);
    let a = load_64(bytes, 0).wrapping_mul(K2);
    let b = load_64(bytes, 8);
    let c = load_64(bytes, len - 8).wrapping_mul(mul);
    let d = load_64(bytes, len - 16).wrapping_mul(K2);
    let (y, v) = mix_ends(a, b, c, d);
    let z = hash_16(y, v, mul);
    let e = load_64(bytes, 16).wrapping_mul(mul);
    let f = load_64(bytes, 24);
    let g = y.wrapping_add(load_64(bytes, len - 32)).wrapping_mul(mul);
    let h = z.wrapping_add(load_64(bytes, len - 24)).wrapping_mul(mul);
    let u = e.wrapping_add(f).rotate_right(43);
    let u = u.wrapping_add(g.rotate_right(30)).wrapping_add(h);
    let v = f.wrapping_add(a).rotate_right(18);
    hash_16(u, v.wrapping_add(e).wrapping_add(g), mul)
}

/// Combines the first and the last 16 bytes of an input.
fn mix_ends(a: u64, b: u64, c: u64, d: u64) -> (u64, u64) {
    let u = a.wrapping_add(b).rotate_right(43);
    let v = b.wrapping_add(K2).rotate_right(18);
    (
        u.wrapping_add(c.rotate_right(30)).wrapping_add(d),
        v.wrapping_add(a).wrapping_add(c),
    )
}

fn hash_more_than_64(bytes: &[u8]) -> u64 {
    const SEED: u64 = 81;
    let len = bytes.len();
    // The last block overlaps the one before it unless 64 divides the length.
    let last_block = &bytes[len - 64..];
    let last_len = (len as u64 - 1) & 63;

    let y = SEED.wrapping_mul(K1).wrapping_add(113);
    let mut state = State {
        x: SEED.wrapping_mul(K2).wrapping_add(load_64(bytes, 0)),
        y,
        z: shift_mix(y.wrapping_mul(K2).wrapping_add(113)).wrapping_mul(K2),
        v: (0, 0),
        w: (0, 0),
    };
    for block in bytes[..len - 1].as_chunks::<64>().0 {
        state.add_block(block, K1, 1);
        std::mem::swap(&mut state.x, &mut state.z);
    }
    let mul = K1.wrapping_add((state.z & 0xff) << 1);
    state.w.0 = state.w.0.wrapping_add(last_len);
    state.v.0 = state.v.0.wrapping_add(state.w.0);
    state.w.0 = state.w.0.wrapping_add(state.v.0);
    state.add_block(last_block, mul, 9);

    let State { x, y, z, v, w } = state;
    let u = hash_16(v.0, w.0, mul).wrapping_add(shift_mix(y).wrapping_mul(K0));
    hash_16(
        u.wrapping_add(x),
        hash_16(v.1, w.1, mul).wrapping_add(z),
        mul,
    )
}

/// What the hash of a longer input keeps from one block to the next.
struct State {
    x: u64,
    y: u64,
    z: u64,
    v: (u64, u64),
    w: (u64, u64),
}

impl State {
    fn add_block(&mut self, block: &[u8], mul: u64, factor: u64) {
        let State { x, y, z, v, w } = self;
        *x = x.wrapping_add(*y).wrapping_add(v.0);
        *x = x.wrapping_add(load_64(block, 8));
        *x = x.rotate_right(37).wrapping_mul(mul) ^ w.1.wrapping_mul(factor);
        *y = y.wrapping_add(v.1).wrapping_add(load_64(block, 48));
        *y = y.rotate_right(42).wrapping_mul(mul);
        *y = y.wrapping_add(v.0.wrapping_mul(factor));
        *y = y.wrapping_add(load_64(block, 40));
        *z = z.wrapping_add(w.0).rotate_right(33).wrapping_mul(mul);
        *v = hash_32(&block[..32], v.1.wrapping_mul(mul), x.wrapping_add(w.0));
        let seed = y.wrapping_add(load_64(block, 16));
        *w = hash_32(&block[32..], z.wrapping_add(w.1), seed);
    }
}

fn hash_32(bytes: &[u8], seed_a: u64, seed_b: u64) -> (u64, u64) {
    let last = load_64(bytes, 24);
    let first = seed_a.wrapping_add(load_64(bytes, 0));
    let b = seed_b.wrapping_add(first).wrapping_add(last);
    let a = first
        .wrapping_add(load_64(bytes, 8))
        .wrapping_add(load_64(bytes, 16));
    let b = b.rotate_right(21).wrapping_add(a.rotate_right(44));
    (a.wrapping_add(last), b.wrapping_add(first))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values of Guava's `Hashing.farmHashFingerprint64()` for the bytes
    /// 3, 10, 17 and so on, at every length where the algorithm changes.
    #[test]
    fn matches_guava() {
        for (len, expected) in [
            (0, 0x9ae1_6a3b_2f90_404f),
            (1, 0xbec0_9cc4_4746_9d8b),
            (3, 0x40b4_412e_33ee_fd64),
            (4, 0xf3c7_ee05_197a_7b92),
            (7, 0x4fef_0b39_c12a_a9a4),
            (8, 0x0c97_ecbc_1e9d_2626),
            (16, 0x7eda_0ed8_c837_a168),
            (17, 0xc951_8fe6_3ebf_6127),
            (32, 0xa53f_806f_23a3_14e8),
            (33, 0xc24f_9d7c_e864_f0e9),
            (64, 0x0566_266c_b579_eca2),
            (65, 0x77e0_8677_14e6_b0e4),
            (127, 0xcaa1_9a12_c827_3b7e),
            (128, 0x6668_2396_0b3a_c271),
            (129, 0x9820_6b85_79bc_a083),
            (192, 0x3fb4_2d06_dd42_f727),
            (1000, 0xe021_806c_c1e3_dc4c),
        ] {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 7 + 3) as u8).collect();
            assert_eq!(farm_hash_fingerprint_64(&bytes), expected, "{len} bytes");
        }
    }
}
