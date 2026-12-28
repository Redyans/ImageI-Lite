use texture2ddecoder as tex;

#[derive(Clone, Copy)]
pub(super) enum Format {
    Raw(Raw),
    Block(Codec, usize, usize, usize),
    Pvrtc { two: bool, opaque: bool },
}
#[derive(Clone, Copy)]
pub(super) struct Raw {
    pub names: [u8; 4],
    pub bits: [u8; 4],
    pub float: bool,
    pub big: bool,
}
#[derive(Clone, Copy)]
pub(super) enum Codec {
    Bc1,
    Bc1a,
    Bc2,
    Bc3,
    Bc4,
    Bc5,
    Bc4s,
    Bc5s,
    Bc6,
    Bc6s,
    Bc7,
    Etc1,
    Etc2,
    Etc2a1,
    Etc2a8,
    EacR,
    EacRs,
    EacRg,
    EacRgs,
    Astc,
    Atc,
    Atca,
}
const ASTC: [(usize, usize); 14] = [
    (4, 4),
    (5, 4),
    (5, 5),
    (6, 5),
    (6, 6),
    (8, 5),
    (8, 6),
    (8, 8),
    (10, 5),
    (10, 6),
    (10, 8),
    (10, 10),
    (12, 10),
    (12, 12),
];
fn astc(index: usize) -> Option<Format> {
    let (w, h) = *ASTC.get(index)?;
    Some(Format::Block(Codec::Astc, w, h, 16))
}
fn block(codec: Codec, bytes: usize) -> Format {
    Format::Block(codec, 4, 4, bytes)
}
fn raw(names: &[u8], bits: u8, float: bool, big: bool) -> Format {
    let mut r = Raw {
        names: [0; 4],
        bits: [0; 4],
        float,
        big,
    };
    r.names[..names.len()].copy_from_slice(names);
    r.bits[..names.len()].fill(bits);
    Format::Raw(r)
}
fn packed(names: [u8; 4], bits: [u8; 4], big: bool) -> Format {
    Format::Raw(Raw {
        names,
        bits,
        float: false,
        big,
    })
}
impl Format {
    pub fn block(self) -> (usize, usize, usize) {
        match self {
            Self::Raw(r) => (
                1,
                1,
                r.bits.iter().map(|&v| usize::from(v)).sum::<usize>() / 8,
            ),
            Self::Block(_, w, h, bytes) => (w, h, bytes),
            Self::Pvrtc { two, .. } => (if two { 8 } else { 4 }, 4, 8),
        }
    }
    pub fn decode(self, bytes: &[u8], pixels: &mut [u32; 144]) -> Option<()> {
        use Codec::*;
        match self {
            Self::Raw(raw) => pixels[0] = raw.pixel(bytes)?,
            Self::Pvrtc { .. } => return None,
            Self::Block(codec, w, h, _) => match codec {
                Bc1 => tex::decode_bc1_block(bytes, pixels),
                Bc1a => tex::decode_bc1a_block(bytes, pixels),
                Bc2 => tex::decode_bc2_block(bytes, pixels),
                Bc3 => tex::decode_bc3_block(bytes, pixels),
                Bc4 => tex::decode_bc4_block(bytes, pixels),
                Bc5 => tex::decode_bc5_block(bytes, pixels),
                Bc4s | Bc5s => {
                    pixels[..16].fill(0xff000000);
                    signed_bc4(bytes, pixels, 16);
                    if matches!(codec, Bc5s) {
                        signed_bc4(&bytes[8..], pixels, 8);
                    }
                }
                Bc6 => tex::decode_bc6_block_unsigned(bytes, pixels),
                Bc6s => tex::decode_bc6_block_signed(bytes, pixels),
                Bc7 => tex::decode_bc7_block(bytes, pixels),
                Etc1 => tex::decode_etc1_block(bytes, pixels),
                Etc2 => tex::decode_etc2_rgb_block(bytes, pixels),
                Etc2a1 => tex::decode_etc2_rgba1_block(bytes, pixels),
                Etc2a8 => tex::decode_etc2_rgba8_block(bytes, pixels),
                EacR => tex::decode_eacr_block(bytes, pixels),
                EacRs => tex::decode_eacr_signed_block(bytes, pixels),
                EacRg => tex::decode_eacrg_block(bytes, pixels),
                EacRgs => tex::decode_eacrg_signed_block(bytes, pixels),
                Astc => tex::decode_astc_block(bytes, w, h, pixels),
                Atc => tex::decode_atc_rgb4_block(bytes, pixels),
                Atca => tex::decode_atc_rgba8_block(bytes, pixels),
            },
        }
        Some(())
    }
}
// Signed BC4/BC5 endpoints represent [-1, 1]. Map this interval to the
// 8-bit preview interval, so zero lies near the middle of the channel.
fn signed_bc4(data: &[u8], pixels: &mut [u32], shift: u32) {
    let a = (data[0] as i8 as i32).max(-127);
    let b = (data[1] as i8 as i32).max(-127);
    let mut values = [a, b, 0, 0, 0, 0, -127, 127];
    if a > b {
        for i in 1..=6 {
            values[i + 1] = ((7 - i) as i32 * a + i as i32 * b) / 7;
        }
    } else {
        for i in 1..=4 {
            values[i + 1] = ((5 - i) as i32 * a + i as i32 * b) / 5;
        }
    }
    let mut bits = [0; 8];
    bits[..6].copy_from_slice(&data[2..8]);
    let mut indices = u64::from_le_bytes(bits);
    for pixel in &mut pixels[..16] {
        let value = ((values[(indices & 7) as usize] + 127) * 255 + 127) / 254;
        *pixel |= (value as u32) << shift;
        indices >>= 3;
    }
}
impl Raw {
    fn pixel(self, bytes: &[u8]) -> Option<u32> {
        let mut out = [0, 0, 0, 255];
        let separate = self.bits.iter().all(|n| matches!(n, 0 | 8 | 16 | 32));
        let mut bit = 0usize;
        for i in 0..4 {
            let n = usize::from(self.bits[i]);
            if n == 0 {
                continue;
            }
            let value = if separate {
                let part = bytes.get(bit / 8..(bit + n) / 8)?;
                let mut b = [0u8; 4];
                if self.big {
                    for (dst, src) in b.iter_mut().zip(part.iter().rev()) {
                        *dst = *src;
                    }
                } else {
                    b[..part.len()].copy_from_slice(part);
                }
                let v = u32::from_le_bytes(b);
                if self.float {
                    let f = if n == 32 {
                        f32::from_bits(v)
                    } else if n == 16 {
                        half(v as u16)
                    } else {
                        return None;
                    };
                    (f.clamp(0., 1.) * 255. + 0.5) as u8
                } else {
                    ((u64::from(v) * 255 + ((1u64 << n) - 1) / 2) / ((1u64 << n) - 1)) as u8
                }
            } else {
                if bytes.len() > 8 || n > 16 {
                    return None;
                }
                let mut b = [0u8; 8];
                if self.big {
                    for (dst, src) in b.iter_mut().zip(bytes.iter().rev()) {
                        *dst = *src;
                    }
                } else {
                    b[..bytes.len()].copy_from_slice(bytes);
                }
                let max = (1u64 << n) - 1;
                ((((u64::from_le_bytes(b) >> bit) & max) * 255 + max / 2) / max) as u8
            };
            bit += n;
            match self.names[i] {
                b'r' => out[0] = value,
                b'g' => out[1] = value,
                b'b' => out[2] = value,
                b'a' => out[3] = value,
                b'l' => out[..3].fill(value),
                _ => {}
            }
        }
        Some(u32::from_le_bytes([out[2], out[1], out[0], out[3]]))
    }
}
fn half(n: u16) -> f32 {
    let sign = if n & 0x8000 != 0 { -1. } else { 1. };
    let exponent = (n >> 10) & 31;
    let mantissa = f32::from(n & 1023) / 1024.;
    sign * match exponent {
        0 => mantissa * 2f32.powi(-14),
        31 => {
            if mantissa == 0. {
                f32::INFINITY
            } else {
                f32::NAN
            }
        }
        e => (1. + mantissa) * 2f32.powi(i32::from(e) - 15),
    }
}

pub(super) fn gl(kind: u32, ty: u32, layout: u32, big: bool) -> Option<Format> {
    use Codec::*;
    if ty != 0 {
        let names: &[u8] = match layout {
            0x1908 => b"rgba",
            0x1907 => b"rgb",
            0x80e1 => b"bgra",
            0x80e0 => b"bgr",
            0x1903 => b"r",
            0x8227 => b"rg",
            0x1909 => b"l",
            0x190a => b"la",
            0x1906 => b"a",
            _ => return None,
        };
        return match ty {
            0x1401 => Some(raw(names, 8, false, big)),
            0x1403 => Some(raw(names, 16, false, big)),
            0x140b => Some(raw(names, 16, true, big)),
            0x1406 => Some(raw(names, 32, true, big)),
            0x8363 if names == b"rgb" => Some(packed(*b"bgr\0", [5, 6, 5, 0], big)),
            0x8033 if names == b"rgba" => Some(packed(*b"abgr", [4, 4, 4, 4], big)),
            0x8034 if names == b"rgba" => Some(packed(*b"abgr", [1, 5, 5, 5], big)),
            _ => None,
        };
    }
    Some(match kind {
        0x83f0 | 0x8c4c => block(Bc1, 8),
        0x83f1 | 0x8c4d => block(Bc1a, 8),
        0x83f2 | 0x8c4e => block(Bc2, 16),
        0x83f3 | 0x8c4f => block(Bc3, 16),
        0x8dbb => block(Bc4, 8),
        0x8dbc => block(Bc4s, 8),
        0x8dbd => block(Bc5, 16),
        0x8dbe => block(Bc5s, 16),
        0x8e8f => block(Bc6, 16),
        0x8e8e => block(Bc6s, 16),
        0x8e8c | 0x8e8d => block(Bc7, 16),
        0x8d64 => block(Etc1, 8),
        0x9274 | 0x9275 => block(Etc2, 8),
        0x9276 | 0x9277 => block(Etc2a1, 8),
        0x9278 | 0x9279 => block(Etc2a8, 16),
        0x9270 => block(EacR, 8),
        0x9271 => block(EacRs, 8),
        0x9272 => block(EacRg, 16),
        0x9273 => block(EacRgs, 16),
        0x93b0..=0x93bd => return astc((kind - 0x93b0) as usize),
        0x93d0..=0x93dd => return astc((kind - 0x93d0) as usize),
        0x8c00 => Format::Pvrtc {
            two: false,
            opaque: true,
        },
        0x8c01 => Format::Pvrtc {
            two: true,
            opaque: true,
        },
        0x8c02 => Format::Pvrtc {
            two: false,
            opaque: false,
        },
        0x8c03 => Format::Pvrtc {
            two: true,
            opaque: false,
        },
        0x8c92 => block(Atc, 8),
        0x87ee => block(Atca, 16),
        _ => return None,
    })
}
pub(super) fn vk(id: u32) -> Option<Format> {
    use Codec::*;
    Some(match id {
        2 => packed(*b"abgr", [4, 4, 4, 4], false),
        3 => packed(*b"argb", [4, 4, 4, 4], false),
        4 => packed(*b"bgr\0", [5, 6, 5, 0], false),
        5 => packed(*b"rgb\0", [5, 6, 5, 0], false),
        6 => packed(*b"abgr", [1, 5, 5, 5], false),
        7 => packed(*b"argb", [1, 5, 5, 5], false),
        8 => packed(*b"bgra", [5, 5, 5, 1], false),
        9 | 15 => raw(b"r", 8, false, false),
        16 | 22 => raw(b"rg", 8, false, false),
        23 | 29 => raw(b"rgb", 8, false, false),
        30 | 36 => raw(b"bgr", 8, false, false),
        37 | 43 | 51 | 57 => raw(b"rgba", 8, false, false),
        44 | 50 => raw(b"bgra", 8, false, false),
        70 => raw(b"r", 16, false, false),
        77 => raw(b"rg", 16, false, false),
        84 => raw(b"rgb", 16, false, false),
        91 => raw(b"rgba", 16, false, false),
        76 => raw(b"r", 16, true, false),
        83 => raw(b"rg", 16, true, false),
        90 => raw(b"rgb", 16, true, false),
        97 => raw(b"rgba", 16, true, false),
        100 => raw(b"r", 32, true, false),
        103 => raw(b"rg", 32, true, false),
        106 => raw(b"rgb", 32, true, false),
        109 => raw(b"rgba", 32, true, false),
        131 | 132 => block(Bc1, 8),
        133 | 134 => block(Bc1a, 8),
        135 | 136 => block(Bc2, 16),
        137 | 138 => block(Bc3, 16),
        139 => block(Bc4, 8),
        140 => block(Bc4s, 8),
        141 => block(Bc5, 16),
        142 => block(Bc5s, 16),
        143 => block(Bc6, 16),
        144 => block(Bc6s, 16),
        145 | 146 => block(Bc7, 16),
        147 | 148 => block(Etc2, 8),
        149 | 150 => block(Etc2a1, 8),
        151 | 152 => block(Etc2a8, 16),
        153 => block(EacR, 8),
        154 => block(EacRs, 8),
        155 => block(EacRg, 16),
        156 => block(EacRgs, 16),
        157..=184 => return astc(((id - 157) / 2) as usize),
        _ => return None,
    })
}
pub(super) fn pvr(id: u64, channel: u32, big: bool) -> Option<Format> {
    use Codec::*;
    if id >> 32 != 0 {
        let names = (id as u32).to_le_bytes();
        let bits = ((id >> 32) as u32).to_le_bytes();
        let sum: usize = bits.iter().map(|&b| usize::from(b)).sum();
        if sum == 0
            || sum > 128
            || sum % 8 != 0
            || !matches!(channel, 0 | 4 | 8 | 12 | 13)
            || names
                .iter()
                .any(|b| !matches!(b, 0 | b'r' | b'g' | b'b' | b'a' | b'l' | b'x'))
            || bits.iter().any(|&b| b > 32)
        {
            return None;
        }
        let float = matches!(channel, 12 | 13);
        if float && bits.iter().any(|b| !matches!(b, 0 | 16 | 32)) {
            return None;
        }
        return Some(Format::Raw(Raw {
            names,
            bits,
            float,
            big,
        }));
    }
    Some(match id {
        0 => Format::Pvrtc {
            two: true,
            opaque: true,
        },
        1 => Format::Pvrtc {
            two: true,
            opaque: false,
        },
        2 => Format::Pvrtc {
            two: false,
            opaque: true,
        },
        3 => Format::Pvrtc {
            two: false,
            opaque: false,
        },
        6 => block(Etc1, 8),
        7 => block(Bc1a, 8),
        9 => block(Bc2, 16),
        11 => block(Bc3, 16),
        12 => block(if matches!(channel, 1 | 5) { Bc4s } else { Bc4 }, 8),
        13 => block(if matches!(channel, 1 | 5) { Bc5s } else { Bc5 }, 16),
        14 => block(if channel == 12 { Bc6s } else { Bc6 }, 16),
        15 => block(Bc7, 16),
        22 => block(Etc2, 8),
        23 => block(Etc2a8, 16),
        24 => block(Etc2a1, 8),
        25 => block(
            if matches!(channel, 1 | 5) {
                EacRs
            } else {
                EacR
            },
            8,
        ),
        26 => block(
            if matches!(channel, 1 | 5) {
                EacRgs
            } else {
                EacRg
            },
            16,
        ),
        27..=40 => return astc((id - 27) as usize),
        _ => return None,
    })
}
pub(super) fn astc_size(w: usize, h: usize) -> Option<Format> {
    ASTC.contains(&(w, h))
        .then_some(Format::Block(Codec::Astc, w, h, 16))
}
