//! DEFLATE straight into the buffers the parsers read from.
//!
//! The caller owns the output buffer; what is in it before the write position
//! is the history matches may refer to, so a block starts with the last 32 KiB
//! of the one before. The input is read in windows. Tables follow libdeflate:
//! one lookup gives a literal and what comes after it, a second literal or the
//! length of a match, when both codes are short enough.

use std::io::{self, Read};

/// As far as a match can reach back.
pub(crate) const WINDOW: usize = 32 << 10;
/// Bytes that must be free behind the limit of [`Inflater::run`].
pub(crate) const SLACK: usize = 640;

const INPUT: usize = 256 << 10;
/// Zero bytes kept behind the input, so that eight can always be loaded.
const PAD: usize = 64;
/// More input than a block header can take.
const LOW: usize = 1024;

const LITLEN_BITS: u32 = 12;
const DISTANCE_BITS: u32 = 9;
const LITLEN_MASK: u64 = (1 << LITLEN_BITS) - 1;
const DISTANCE_MASK: u64 = (1 << DISTANCE_BITS) - 1;
const LITLEN_ENTRIES: usize = 8192;
const DISTANCE_ENTRIES: usize = 2048;

// Table entries. Bits 0 to 5: bits to drop, extra bits included; 8 to 13: bits
// of the code alone.
const LITERAL: u32 = 1 << 31;
/// A subtable, or the end of the block.
const SPECIAL: u32 = 1 << 15;
/// Match entries: a literal comes first. Literal entries: a second one follows.
const TWO: u32 = 1 << 14;
const END: u32 = 1 << 13;
/// No code at all, together with the two before.
const INVALID: u32 = 1 << 12;

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DISTANCE_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DISTANCE_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
const PRECODE_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Step {
    /// The limit was reached.
    More,
    /// The stream ended.
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Header,
    Codes,
    Stored(usize),
}

#[derive(PartialEq, Eq)]
enum Stop {
    EndOfBlock,
    Limit,
    Input,
    Bad,
}

pub(crate) struct Inflater<R> {
    source: R,
    input: Vec<u8>,
    /// Bytes of `input` that are there.
    end: usize,
    exhausted: bool,
    next: usize,
    bits: u64,
    count: u32,
    state: State,
    last: bool,
    litlen: Box<[u32; LITLEN_ENTRIES]>,
    distance: Box<[u32; DISTANCE_ENTRIES]>,
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("deflate: {what}"))
}

fn litlen_entry(symbol: usize) -> u32 {
    match symbol {
        0..=255 => LITERAL | (symbol as u32) << 16,
        256 => SPECIAL | END,
        257..=285 => {
            let at = symbol - 257;
            (u32::from(LENGTH_BASE[at]) - 3) << 16 | u32::from(LENGTH_EXTRA[at])
        }
        // Only the fixed code has 286 and 287, and no stream may use them.
        _ => SPECIAL | END | INVALID,
    }
}

fn distance_entry(symbol: usize) -> u32 {
    match symbol {
        0..=29 => u32::from(DISTANCE_BASE[symbol]) << 16 | u32::from(DISTANCE_EXTRA[symbol]),
        // Farther back than a match can reach.
        _ => 0xffff << 16 | 13,
    }
}

/// A canonical Huffman table with subtables, filled by doubling. False for a
/// code that is over- or undersubscribed.
///
/// As in zlib, a code may be empty or a single one-bit code if `invalid` says
/// which symbol stands for the bits that mean nothing.
fn build(
    lengths: &[u8],
    bits: u32,
    table: &mut [u32],
    entry: fn(usize) -> u32,
    invalid: Option<u16>,
) -> bool {
    let mut count = [0u32; 16];
    for &length in lengths {
        count[usize::from(length)] += 1;
    }
    let mut offset = [0usize; 17];
    let mut used = 0u32;
    for length in 1..16 {
        offset[length + 1] = offset[length] + count[length] as usize;
        used = (used << 1) + count[length];
    }
    let mut sorted = [0u16; 320];
    let mut place = offset;
    for (symbol, &length) in lengths.iter().enumerate() {
        if length != 0 {
            sorted[place[usize::from(length)]] = symbol as u16;
            place[usize::from(length)] += 1;
        }
    }
    let total = offset[16];
    let make = |symbol: u16, length: u32| entry(usize::from(symbol)) + (length << 8) + length;
    if used < 1 << 15 {
        let Some(invalid) = invalid else {
            return false;
        };
        let zero = match total {
            0 => invalid,
            1 if count[1] == 1 => sorted[0],
            _ => return false,
        };
        for pair in table[..1 << bits].as_chunks_mut::<2>().0 {
            pair[0] = make(zero, 1);
            pair[1] = make(invalid, 1);
        }
        return true;
    }
    if used > 1 << 15 {
        return false;
    }
    let mut index = 0;
    let mut code = 0usize;
    let mut length = 1usize;
    while count[length] == 0 {
        length += 1;
    }
    let mut left = count[length];
    let mut end = 1usize << length;
    while length as u32 <= bits {
        loop {
            table[code] = make(sorted[index], length as u32);
            index += 1;
            if code == end - 1 {
                while (length as u32) < bits {
                    table.copy_within(0..end, end);
                    end <<= 1;
                    length += 1;
                }
                return true;
            }
            let bit = 1usize << (63 - ((code ^ (end - 1)) as u64).leading_zeros());
            code = code & (bit - 1) | bit;
            left -= 1;
            if left == 0 {
                break;
            }
        }
        loop {
            length += 1;
            if length as u32 <= bits {
                table.copy_within(0..end, end);
                end <<= 1;
            }
            left = count[length];
            if left != 0 {
                break;
            }
        }
    }
    let main = (1usize << bits) - 1;
    let mut end = 1usize << bits;
    let mut prefix = usize::MAX;
    let mut start = 0;
    loop {
        if code & main != prefix {
            prefix = code & main;
            start = end;
            let mut own_bits = length as u32 - bits;
            let mut space = left;
            while space < 1 << own_bits {
                own_bits += 1;
                space = (space << 1) + count[(bits + own_bits) as usize];
            }
            end = start + (1 << own_bits);
            if end > table.len() {
                return false;
            }
            table[prefix] = (start as u32) << 16 | SPECIAL | own_bits << 8 | bits;
        }
        let own = make(sorted[index], length as u32 - bits);
        index += 1;
        let step = 1usize << (length as u32 - bits);
        for at in (start + (code >> bits)..end).step_by(step) {
            table[at] = own;
        }
        let full = (1usize << length) - 1;
        if code == full {
            return true;
        }
        let bit = 1usize << (63 - ((code ^ full) as u64).leading_zeros());
        code = code & (bit - 1) | bit;
        left -= 1;
        while left == 0 {
            length += 1;
            left = count[length];
        }
    }
}

/// Packs "literal, then match length" and "literal, literal" into one entry
/// where both codes fit the index.
fn combine(table: &mut [u32], lengths: &[u8]) {
    let mut half = [0u32; 1 << (LITLEN_BITS - 1)];
    half.copy_from_slice(&table[..1 << (LITLEN_BITS - 1)]);
    let mut count = [0u32; 16];
    for &length in lengths {
        count[usize::from(length)] += 1;
    }
    count[0] = 0;
    let mut next = [0u32; 16];
    let mut code = 0u32;
    for length in 1..16 {
        code = (code + count[length - 1]) << 1;
        next[length] = code;
    }
    for (symbol, &length) in lengths.iter().enumerate().take(256) {
        if length == 0 {
            continue;
        }
        let code = next[usize::from(length)];
        next[usize::from(length)] += 1;
        let length = u32::from(length);
        if length >= LITLEN_BITS || symbol >= 128 {
            continue;
        }
        let first = (code.reverse_bits() >> (32 - length)) as usize;
        let room = LITLEN_BITS - length;
        for rest in 0..1usize << room {
            let second = half[rest];
            if second & LITERAL == 0 && second & SPECIAL != 0 {
                continue;
            }
            let own = second >> 8 & 63;
            if own > room {
                continue;
            }
            let bits = (length + own) << 8;
            let entry = if second & LITERAL != 0 {
                let literal = second >> 16 & 0xff;
                if literal >= 128 {
                    continue;
                }
                LITERAL | (symbol as u32) << 16 | literal << 24 | TWO | bits | (length + own)
            } else {
                (symbol as u32) << 24 | second & 0x00ff_0000 | TWO | bits | (length + (second & 63))
            };
            table[first | rest << length] = entry;
        }
    }
}

#[inline(always)]
fn low(value: u64, bits: u32) -> u64 {
    value & !(!0u64).wrapping_shl(bits)
}

#[inline(always)]
fn load(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight bytes"))
}

#[inline(always)]
fn copy_16(bytes: &mut [u8], from: usize, to: usize) {
    let part: [u8; 16] = bytes[from..from + 16].try_into().expect("sixteen bytes");
    bytes[to..to + 16].copy_from_slice(&part);
}

#[inline(always)]
fn copy_8(bytes: &mut [u8], from: usize, to: usize) {
    let part: [u8; 8] = bytes[from..from + 8].try_into().expect("eight bytes");
    bytes[to..to + 8].copy_from_slice(&part);
}

impl<R: Read> Inflater<R> {
    pub(crate) fn new(source: R) -> Self {
        Self {
            source,
            input: vec![0; INPUT + PAD],
            end: 0,
            exhausted: false,
            next: 0,
            bits: 0,
            count: 0,
            state: State::Header,
            last: false,
            litlen: vec![0; LITLEN_ENTRIES].try_into().expect("its size"),
            distance: vec![0; DISTANCE_ENTRIES].try_into().expect("its size"),
        }
    }

    /// Moves what is left of the input to the front and reads on.
    fn fill(&mut self) -> io::Result<()> {
        // Whole bytes waiting in the bit buffer are read again.
        self.next -= self.count as usize / 8;
        self.count %= 8;
        self.bits = low(self.bits, self.count);
        self.input.copy_within(self.next..self.end, 0);
        self.end -= self.next;
        self.next = 0;
        while self.end < INPUT {
            match self.source.read(&mut self.input[self.end..INPUT]) {
                Ok(0) => {
                    self.exhausted = true;
                    break;
                }
                Ok(read) => self.end += read,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => return Err(err),
            }
        }
        let end = self.end;
        self.input[end..end + PAD].fill(0);
        Ok(())
    }

    #[inline(always)]
    fn refill(&mut self) {
        self.bits |= load(&self.input, self.next) << self.count;
        self.next += ((63 - self.count) >> 3) as usize;
        self.count |= 56;
        // Past the end there are only zeros; the caller notices.
        self.next = self.next.min(self.end + 16);
    }

    #[inline(always)]
    fn take(&mut self, bits: u32) -> u32 {
        let value = low(self.bits, bits) as u32;
        self.bits >>= bits;
        self.count -= bits;
        value
    }

    fn past_the_end(&self) -> bool {
        // Whole bytes still in the bit buffer were not used.
        self.next - self.count as usize / 8 > self.end
    }

    fn header(&mut self) -> io::Result<()> {
        self.refill();
        self.last = self.take(1) == 1;
        match self.take(2) {
            0 => {
                let rest = self.count % 8;
                self.take(rest);
                self.refill();
                let length = self.take(16);
                let check = self.take(16);
                if length != !check & 0xffff {
                    return Err(bad("stored block length"));
                }
                self.next -= self.count as usize / 8;
                self.bits = 0;
                self.count = 0;
                self.state = State::Stored(length as usize);
            }
            1 => {
                let mut lengths = [8u8; 288];
                lengths[144..256].fill(9);
                lengths[256..280].fill(7);
                build(
                    &lengths,
                    LITLEN_BITS,
                    &mut self.litlen[..],
                    litlen_entry,
                    None,
                );
                build(
                    &[5; 32],
                    DISTANCE_BITS,
                    &mut self.distance[..],
                    distance_entry,
                    None,
                );
                combine(&mut self.litlen[..], &lengths);
                self.state = State::Codes;
            }
            2 => self.dynamic_header()?,
            _ => return Err(bad("block type")),
        }
        Ok(())
    }

    fn dynamic_header(&mut self) -> io::Result<()> {
        let litlens = self.take(5) as usize + 257;
        let distances = self.take(5) as usize + 1;
        let precodes = self.take(4) as usize + 4;
        if litlens > 286 || distances > 30 {
            return Err(bad("number of codes"));
        }
        let mut lengths = [0u8; 19];
        for (index, &place) in PRECODE_ORDER.iter().enumerate().take(precodes) {
            if index % 16 == 0 {
                self.refill();
            }
            lengths[place] = self.take(3) as u8;
        }
        let mut precode = [0u32; 128];
        if !build(
            &lengths,
            7,
            &mut precode,
            |symbol| (symbol as u32) << 16,
            None,
        ) {
            return Err(bad("code length code"));
        }
        let all = litlens + distances;
        let mut lengths = [0u8; 320];
        let mut at = 0;
        while at < all {
            self.refill();
            let entry = precode[(self.bits & 127) as usize];
            self.take(entry & 63);
            let symbol = entry >> 16;
            let (value, repeat) = match symbol {
                0..=15 => (symbol as u8, 1),
                16 if at == 0 => return Err(bad("repeated code length")),
                16 => (lengths[at - 1], 3 + self.take(2) as usize),
                17 => (0, 3 + self.take(3) as usize),
                _ => (0, 11 + self.take(7) as usize),
            };
            if at + repeat > all {
                return Err(bad("repeated code length"));
            }
            lengths[at..at + repeat].fill(value);
            at += repeat;
        }
        if lengths[256] == 0 {
            return Err(bad("no end of block"));
        }
        if !build(
            &lengths[litlens..all],
            DISTANCE_BITS,
            &mut self.distance[..],
            distance_entry,
            Some(31),
        ) {
            return Err(bad("distance code"));
        }
        if !build(
            &lengths[..litlens],
            LITLEN_BITS,
            &mut self.litlen[..],
            litlen_entry,
            Some(287),
        ) {
            return Err(bad("literal and length code"));
        }
        combine(&mut self.litlen[..], &lengths[..litlens]);
        self.state = State::Codes;
        Ok(())
    }

    /// Writes from `at` until `limit` is reached, a little past it if need be.
    /// Everything in `out` before `at` is history.
    pub(crate) fn run(
        &mut self,
        out: &mut [u8],
        at: usize,
        limit: usize,
    ) -> io::Result<(Step, usize)> {
        assert!(limit + SLACK <= out.len() && at <= limit);
        let mut at = at;
        loop {
            if !self.exhausted && self.end - self.next < LOW {
                self.fill()?;
            }
            if self.past_the_end() {
                return Err(bad("the data ends early"));
            }
            match self.state {
                State::Header if self.last => return Ok((Step::Done, at)),
                _ if at >= limit => return Ok((Step::More, at)),
                State::Header => self.header()?,
                State::Stored(left) => {
                    let part = left.min(limit - at).min(self.end - self.next);
                    if part == 0 && left > 0 {
                        return Err(bad("the data ends early"));
                    }
                    out[at..at + part].copy_from_slice(&self.input[self.next..self.next + part]);
                    at += part;
                    self.next += part;
                    self.state = match left - part {
                        0 => State::Header,
                        left => State::Stored(left),
                    };
                }
                State::Codes => {
                    let (stop, end) = self.codes(out, at, limit);
                    at = end;
                    match stop {
                        Stop::EndOfBlock => self.state = State::Header,
                        Stop::Limit | Stop::Input => {}
                        Stop::Bad => return Err(bad("invalid data")),
                    }
                }
            }
        }
    }

    fn codes(&mut self, out: &mut [u8], at: usize, limit: usize) -> (Stop, usize) {
        let litlen = &*self.litlen;
        let distance = &*self.distance;
        let input = &self.input[..];
        let out = &mut out[..limit + SLACK];
        // One round takes less than 16 bytes.
        let input_limit = if self.exhausted {
            self.end + 8
        } else {
            self.end - 16
        };
        let (mut next, mut bits, mut count) = (self.next, self.bits, self.count);
        let mut at = at;
        macro_rules! refill {
            () => {
                bits |= load(input, next).wrapping_shl(count);
                next += (!count >> 3 & 7) as usize;
                count |= 56;
            };
        }
        // `count` is kept modulo 64 in its low six bits only.
        let stop;
        refill!();
        let mut entry = litlen[(bits & LITLEN_MASK) as usize];
        loop {
            if next > input_limit {
                stop = if self.exhausted {
                    Stop::Bad
                } else {
                    Stop::Input
                };
                break;
            }
            if at >= limit {
                stop = Stop::Limit;
                break;
            }
            let mut before = bits;
            bits = bits.wrapping_shr(entry);
            count = count.wrapping_sub(entry);
            if entry & LITERAL != 0 {
                let two = (entry >> 16) as u16 & 0x7fff;
                out[at..at + 2].copy_from_slice(&two.to_le_bytes());
                at += 1 + (entry >> 14 & 1) as usize;
                entry = litlen[(bits & LITLEN_MASK) as usize];
                refill!();
                continue;
            }
            if entry & SPECIAL != 0 {
                if entry & END != 0 {
                    stop = if entry & INVALID == 0 {
                        Stop::EndOfBlock
                    } else {
                        Stop::Bad
                    };
                    break;
                }
                let index = (entry >> 16) as usize + low(bits, entry >> 8) as usize;
                entry = litlen[index % LITLEN_ENTRIES];
                before = bits;
                bits = bits.wrapping_shr(entry);
                count = count.wrapping_sub(entry);
                if entry & LITERAL != 0 {
                    out[at] = (entry >> 16) as u8;
                    at += 1;
                    refill!();
                    entry = litlen[(bits & LITLEN_MASK) as usize];
                    continue;
                }
                if entry & SPECIAL != 0 {
                    stop = if entry & INVALID == 0 {
                        Stop::EndOfBlock
                    } else {
                        Stop::Bad
                    };
                    break;
                }
            }
            out[at] = (entry >> 24) as u8;
            at += (entry >> 14 & 1) as usize;
            let length = 3
                + (entry >> 16 & 0xff) as usize
                + low(before, entry).wrapping_shr(entry >> 8) as usize;
            let mut own = distance[(bits & DISTANCE_MASK) as usize];
            if own & SPECIAL != 0 {
                bits >>= DISTANCE_BITS;
                count = count.wrapping_sub(DISTANCE_BITS);
                let index = (own >> 16) as usize + low(bits, own >> 8) as usize;
                own = distance[index % DISTANCE_ENTRIES];
            }
            before = bits;
            bits = bits.wrapping_shr(own);
            count = count.wrapping_sub(own);
            let back = (own >> 16) as usize + low(before, own).wrapping_shr(own >> 8) as usize;
            if count & 63 < LITLEN_BITS {
                refill!();
            }
            entry = litlen[(bits & LITLEN_MASK) as usize];
            refill!();
            if back > at.min(WINDOW) {
                stop = Stop::Bad;
                break;
            }
            let mut from = at - back;
            let mut to = at;
            at += length;
            if back >= 16 {
                copy_16(out, from, to);
                copy_16(out, from + 16, to + 16);
                while to + 32 < at {
                    from += 32;
                    to += 32;
                    copy_16(out, from, to);
                    copy_16(out, from + 16, to + 16);
                }
            } else if back >= 8 {
                while to < at {
                    copy_8(out, from, to);
                    from += 8;
                    to += 8;
                }
            } else {
                while to < at {
                    out[to] = out[from];
                    from += 1;
                    to += 1;
                }
            }
        }
        self.next = next;
        self.count = count & 63;
        self.bits = low(bits, self.count);
        (stop, at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Everything a reader gets, in output blocks of `block` bytes.
    fn inflate(data: &[u8], piece: usize, block: usize) -> io::Result<Vec<u8>> {
        struct Pieces<'a>(&'a [u8], usize);
        impl Read for Pieces<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let part = self.0.len().min(self.1).min(buf.len());
                buf[..part].copy_from_slice(&self.0[..part]);
                self.0 = &self.0[part..];
                Ok(part)
            }
        }
        let mut inflater = Inflater::new(Pieces(data, piece));
        let mut all = Vec::new();
        let mut buffer = vec![0u8; WINDOW + block + SLACK];
        let mut at = 0;
        loop {
            let (step, end) = inflater.run(&mut buffer, at, at + block)?;
            all.extend_from_slice(&buffer[at..end]);
            if step == Step::Done {
                return Ok(all);
            }
            let keep = end.min(WINDOW);
            buffer.copy_within(end - keep..end, 0);
            at = keep;
        }
    }

    fn deflate(text: &[u8], level: u32) -> Vec<u8> {
        let mut encoder =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::new(level));
        encoder.write_all(text).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn gives_back_what_was_compressed() {
        let mut state = 1u64;
        let mut random = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut texts: Vec<Vec<u8>> = vec![Vec::new(), b"a".to_vec(), vec![b'x'; 100_000]];
        texts.push((0..700_000).map(|_| random() as u8).collect());
        texts.push(
            (0..60_000u32)
                .flat_map(|i| {
                    format!(
                        "{},{:02}:{:02}:00,{}\n",
                        i / 20,
                        i % 24,
                        random() % 60,
                        random() % 5000
                    )
                    .into_bytes()
                })
                .collect(),
        );
        for text in &texts {
            for level in [0, 1, 6, 9] {
                let packed = deflate(text, level);
                for (piece, block) in [(usize::MAX, 1 << 20), (1000, 5000), (7, 100_000)] {
                    assert!(
                        inflate(&packed, piece, block).unwrap() == *text,
                        "level {level}"
                    );
                }
                for cut in [packed.len() / 2, packed.len() - 1] {
                    assert!(inflate(&packed[..cut], usize::MAX, 5000).is_err());
                }
            }
        }
    }
}
