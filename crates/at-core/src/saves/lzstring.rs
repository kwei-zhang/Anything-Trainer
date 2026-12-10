//! LZString's base64 form, which RPG Maker MV uses for `.rpgsave` files.
//! Strings are UTF-16, as in JavaScript.

use std::collections::{HashMap, HashSet};

const KEYS: &[u8; 65] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/=";

struct Bits {
    out: Vec<u16>,
    val: u32,
    pos: u32,
    width: u32,
}

impl Bits {
    fn bit(&mut self, b: u32) {
        self.val = (self.val << 1) | b;
        if self.pos == self.width - 1 {
            self.pos = 0;
            self.out.push(self.val as u16);
            self.val = 0;
        } else {
            self.pos += 1;
        }
    }

    /// `n` bits of `v`, lowest first.
    fn bits(&mut self, mut v: u32, n: u32) {
        for _ in 0..n {
            self.bit(v & 1);
            v >>= 1;
        }
    }
}

fn compress(input: &[u16], width: u32) -> Vec<u16> {
    let mut dict: HashMap<Vec<u16>, u32> = HashMap::new();
    let mut to_create: HashSet<Vec<u16>> = HashSet::new();
    let mut w: Vec<u16> = Vec::new();
    let mut enlarge_in: u32 = 2;
    let mut dict_size: u32 = 3;
    let mut num_bits: u32 = 2;
    let mut b = Bits {
        out: Vec::new(),
        val: 0,
        pos: 0,
        width,
    };

    let emit_w = |w: &[u16],
                  b: &mut Bits,
                  dict: &HashMap<Vec<u16>, u32>,
                  to_create: &mut HashSet<Vec<u16>>,
                  enlarge_in: &mut u32,
                  num_bits: &mut u32| {
        if to_create.remove(w) {
            let c = u32::from(w[0]);
            if c < 256 {
                b.bits(0, *num_bits);
                b.bits(c, 8);
            } else {
                b.bits(1, *num_bits);
                b.bits(c, 16);
            }
            *enlarge_in -= 1;
            if *enlarge_in == 0 {
                *enlarge_in = 1 << *num_bits;
                *num_bits += 1;
            }
        } else {
            b.bits(dict[w], *num_bits);
        }
        *enlarge_in -= 1;
        if *enlarge_in == 0 {
            *enlarge_in = 1 << *num_bits;
            *num_bits += 1;
        }
    };

    for &c in input {
        let key = vec![c];
        if !dict.contains_key(&key) {
            dict.insert(key.clone(), dict_size);
            dict_size += 1;
            to_create.insert(key);
        }
        let mut wc = w.clone();
        wc.push(c);
        if dict.contains_key(&wc) {
            w = wc;
        } else {
            emit_w(
                &w,
                &mut b,
                &dict,
                &mut to_create,
                &mut enlarge_in,
                &mut num_bits,
            );
            dict.insert(wc, dict_size);
            dict_size += 1;
            w = vec![c];
        }
    }
    if !w.is_empty() {
        emit_w(
            &w,
            &mut b,
            &dict,
            &mut to_create,
            &mut enlarge_in,
            &mut num_bits,
        );
    }
    b.bits(2, num_bits);
    loop {
        b.val <<= 1;
        if b.pos == width - 1 {
            b.out.push(b.val as u16);
            break;
        }
        b.pos += 1;
    }
    b.out
}

pub fn compress_to_base64(text: &str) -> String {
    let input: Vec<u16> = text.encode_utf16().collect();
    let mut out: String = compress(&input, 6)
        .into_iter()
        .map(|v| KEYS[v as usize] as char)
        .collect();
    while !out.len().is_multiple_of(4) {
        out.push('=');
    }
    out
}

struct Reader<'a> {
    data: &'a [u8],
    val: u32,
    pos: u32,
    index: usize,
    reset: u32,
}

impl Reader<'_> {
    fn next(&self, i: usize) -> u32 {
        self.data.get(i).map_or(0, |&v| u32::from(v))
    }

    fn bits(&mut self, n: u32) -> u32 {
        let mut bits = 0;
        for k in 0..n {
            let b = u32::from(self.val & self.pos > 0);
            self.pos >>= 1;
            if self.pos == 0 {
                self.pos = self.reset;
                self.val = self.next(self.index);
                self.index += 1;
            }
            bits |= b << k;
        }
        bits
    }
}

fn decompress(data: &[u8], reset: u32) -> Option<Vec<u16>> {
    let mut dict: Vec<Vec<u16>> = vec![Vec::new(); 3];
    let mut enlarge_in: u32 = 4;
    let mut num_bits: u32 = 3;
    let mut r = Reader {
        data,
        val: u32::from(*data.first()?),
        pos: reset,
        index: 1,
        reset,
    };
    let c = match r.bits(2) {
        0 => r.bits(8) as u16,
        1 => r.bits(16) as u16,
        _ => return Some(Vec::new()),
    };
    dict.push(vec![c]);
    let mut w = vec![c];
    let mut result = w.clone();
    loop {
        if r.index > data.len() {
            return None;
        }
        let mut c = r.bits(num_bits) as usize;
        match c {
            0 | 1 => {
                let ch = r.bits(if c == 0 { 8 } else { 16 }) as u16;
                dict.push(vec![ch]);
                c = dict.len() - 1;
                enlarge_in -= 1;
            }
            2 => return Some(result),
            _ => {}
        }
        if enlarge_in == 0 {
            enlarge_in = 1 << num_bits;
            num_bits += 1;
        }
        let entry = if c < dict.len() {
            dict[c].clone()
        } else if c == dict.len() {
            let mut e = w.clone();
            e.push(w[0]);
            e
        } else {
            return None;
        };
        result.extend_from_slice(&entry);
        let mut next = w;
        next.push(entry[0]);
        dict.push(next);
        enlarge_in -= 1;
        w = entry;
        if enlarge_in == 0 {
            enlarge_in = 1 << num_bits;
            num_bits += 1;
        }
        if num_bits > 31 {
            return None;
        }
    }
}

pub fn decompress_from_base64(text: &str) -> Option<String> {
    let data: Vec<u8> = text
        .bytes()
        .filter(|&b| b != b'=')
        .map(|b| KEYS.iter().position(|&k| k == b).map(|p| p as u8))
        .collect::<Option<_>>()?;
    if data.is_empty() {
        return None;
    }
    let out = decompress(&data, 32)?;
    if out.is_empty() {
        return None;
    }
    String::from_utf16(&out).ok()
}
