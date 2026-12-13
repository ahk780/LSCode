//! Compact, zero-dependency ISO/IEC 18004 QR Code encoder (Byte mode, ECC Level L, Versions 1–14).
//!
//! Used to render crisp inline-SVG QR codes in the desktop Channels hub and compact Unicode
//! half-block QR codes in the terminal CLI — primarily for WhatsApp multi-device linking — without
//! any external crates or network image fetches.

/// A square QR code matrix (`size x size`, without quiet zone). `true` = dark module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrMatrix {
    pub version: u8,
    pub size: usize,
    modules: Vec<bool>,
}

impl QrMatrix {
    #[inline]
    pub fn get(&self, row: usize, col: usize) -> bool {
        self.modules[row * self.size + col]
    }

    /// Renders a self-contained SVG using a single `<path>` with crisp pixel edges.
    /// Safe under LS Code's strict CSP (`default-src 'none'; img-src 'self' data:`).
    pub fn to_svg(&self, quiet_zone: usize) -> String {
        let total = self.size + quiet_zone * 2;
        let mut path = String::with_capacity(self.size * self.size * 6);
        for r in 0..self.size {
            let mut c = 0;
            while c < self.size {
                if self.get(r, c) {
                    let start = c;
                    while c < self.size && self.get(r, c) {
                        c += 1;
                    }
                    let run = c - start;
                    let x = start + quiet_zone;
                    let y = r + quiet_zone;
                    use std::fmt::Write;
                    let _ = write!(path, "M{x},{y}h{run}v1h-{run}z");
                } else {
                    c += 1;
                }
            }
        }
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {total} {total}\" shape-rendering=\"crispEdges\" role=\"img\" aria-label=\"QR code\"><rect width=\"100%\" height=\"100%\" fill=\"#ffffff\"/><path fill=\"#111111\" d=\"{path}\"/></svg>"
        )
    }

    /// Renders a compact terminal QR code using Unicode upper/lower half-block characters
    /// (two module rows per terminal line) with a 2-module white border so phones scan it easily.
    pub fn to_unicode(&self) -> String {
        let q = 2usize;
        let total = self.size + q * 2;
        let at = |r: usize, c: usize| -> bool {
            if r < q || c < q || r >= q + self.size || c >= q + self.size {
                false
            } else {
                self.get(r - q, c - q)
            }
        };
        let mut out = String::with_capacity((total / 2 + 1) * (total * 3 + 2));
        let mut r = 0;
        while r < total {
            for c in 0..total {
                // Dark modules are drawn as empty spaces or filled blocks depending on polarity.
                // On dark terminals, white = `█` and dark = ` ` gives best contrast and scans cleanly.
                let top_white = !at(r, c);
                let bot_white = if r + 1 < total { !at(r + 1, c) } else { true };
                let ch = match (top_white, bot_white) {
                    (true, true) => '█',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (false, false) => ' ',
                };
                out.push(ch);
            }
            out.push('\n');
            r += 2;
        }
        out
    }
}

/// Version parameters for ECC Level L (ISO/IEC 18004 Table 9, Versions 1..=14).
struct VersionSpec {
    version: u8,
    ec_per_block: usize,
    g1_blocks: usize,
    g1_data: usize,
    g2_blocks: usize,
    g2_data: usize,
    align: &'static [usize],
}

const VERSIONS: &[VersionSpec] = &[
    VersionSpec { version: 1, ec_per_block: 7, g1_blocks: 1, g1_data: 19, g2_blocks: 0, g2_data: 0, align: &[] },
    VersionSpec { version: 2, ec_per_block: 10, g1_blocks: 1, g1_data: 34, g2_blocks: 0, g2_data: 0, align: &[6, 18] },
    VersionSpec { version: 3, ec_per_block: 15, g1_blocks: 1, g1_data: 55, g2_blocks: 0, g2_data: 0, align: &[6, 22] },
    VersionSpec { version: 4, ec_per_block: 20, g1_blocks: 1, g1_data: 80, g2_blocks: 0, g2_data: 0, align: &[6, 26] },
    VersionSpec { version: 5, ec_per_block: 26, g1_blocks: 1, g1_data: 108, g2_blocks: 0, g2_data: 0, align: &[6, 30] },
    VersionSpec { version: 6, ec_per_block: 18, g1_blocks: 2, g1_data: 68, g2_blocks: 0, g2_data: 0, align: &[6, 34] },
    VersionSpec { version: 7, ec_per_block: 20, g1_blocks: 2, g1_data: 78, g2_blocks: 0, g2_data: 0, align: &[6, 22, 38] },
    VersionSpec { version: 8, ec_per_block: 24, g1_blocks: 2, g1_data: 97, g2_blocks: 0, g2_data: 0, align: &[6, 24, 42] },
    VersionSpec { version: 9, ec_per_block: 30, g1_blocks: 2, g1_data: 116, g2_blocks: 0, g2_data: 0, align: &[6, 26, 46] },
    VersionSpec { version: 10, ec_per_block: 18, g1_blocks: 2, g1_data: 68, g2_blocks: 2, g2_data: 69, align: &[6, 28, 50] },
    VersionSpec { version: 11, ec_per_block: 20, g1_blocks: 4, g1_data: 81, g2_blocks: 0, g2_data: 0, align: &[6, 30, 54] },
    VersionSpec { version: 12, ec_per_block: 24, g1_blocks: 2, g1_data: 92, g2_blocks: 2, g2_data: 93, align: &[6, 32, 58] },
    VersionSpec { version: 13, ec_per_block: 26, g1_blocks: 4, g1_data: 107, g2_blocks: 0, g2_data: 0, align: &[6, 34, 62] },
    VersionSpec { version: 14, ec_per_block: 30, g1_blocks: 3, g1_data: 115, g2_blocks: 1, g2_data: 116, align: &[6, 26, 46, 66] },
];

impl VersionSpec {
    fn total_data_cw(&self) -> usize {
        self.g1_blocks * self.g1_data + self.g2_blocks * self.g2_data
    }

    fn count_bits(&self) -> usize {
        if self.version <= 9 { 8 } else { 16 }
    }

    fn max_bytes(&self) -> usize {
        (self.total_data_cw() * 8 - 4 - self.count_bits()) / 8
    }
}

/// Encodes arbitrary UTF-8 text into a standard QR code (Byte mode, ECC Level L).
pub fn encode(data: &str) -> Result<QrMatrix, String> {
    encode_bytes(data.as_bytes())
}

/// Encodes raw bytes into a standard QR code (Byte mode, ECC Level L).
pub fn encode_bytes(bytes: &[u8]) -> Result<QrMatrix, String> {
    let spec = VERSIONS
        .iter()
        .find(|v| bytes.len() <= v.max_bytes())
        .ok_or_else(|| format!("QR payload too large ({} bytes, max 458)", bytes.len()))?;

    let data_cw = build_data_codewords(bytes, spec);
    let final_bits = interleave_with_ec(&data_cw, spec);
    let size = 17 + 4 * (spec.version as usize);

    let mut base = vec![false; size * size];
    let mut is_fn = vec![false; size * size];

    draw_function_patterns(spec, size, &mut base, &mut is_fn);
    place_data_bits(size, &final_bits, &mut base, &is_fn);

    let mut best_mask = 0u8;
    let mut best_score = u32::MAX;
    let mut best_modules = Vec::new();

    for mask in 0..8u8 {
        let mut candidate = base.clone();
        apply_mask(size, mask, &mut candidate, &is_fn);
        draw_format_bits(size, mask, &mut candidate);
        let score = penalty_score(size, &candidate);
        if score < best_score {
            best_score = score;
            best_mask = mask;
            best_modules = candidate;
        }
    }
    let _ = best_mask;

    Ok(QrMatrix { version: spec.version, size, modules: best_modules })
}

fn push_bits(bits: &mut Vec<bool>, val: usize, count: usize) {
    for i in (0..count).rev() {
        bits.push(((val >> i) & 1) != 0);
    }
}

fn build_data_codewords(bytes: &[u8], spec: &VersionSpec) -> Vec<u8> {
    let cap_bits = spec.total_data_cw() * 8;
    let mut bits = Vec::with_capacity(cap_bits);
    // Byte mode indicator: 0100
    push_bits(&mut bits, 0b0100, 4);
    push_bits(&mut bits, bytes.len(), spec.count_bits());
    for &b in bytes {
        push_bits(&mut bits, b as usize, 8);
    }
    // Terminator (up to 4 zero bits)
    let term = (cap_bits - bits.len()).min(4);
    push_bits(&mut bits, 0, term);
    // Pad to byte boundary
    while bits.len() % 8 != 0 {
        bits.push(false);
    }
    let mut out = Vec::with_capacity(spec.total_data_cw());
    for chunk in bits.chunks_exact(8) {
        let mut b = 0u8;
        for &bit in chunk {
            b = (b << 1) | (bit as u8);
        }
        out.push(b);
    }
    let mut pad = 0xECu8;
    while out.len() < spec.total_data_cw() {
        out.push(pad);
        pad = if pad == 0xEC { 0x11 } else { 0xEC };
    }
    out
}

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            p ^= a;
        }
        let hi = (a & 0x80) != 0;
        a <<= 1;
        if hi {
            a ^= 0x1D;
        }
        b >>= 1;
    }
    p
}

fn rs_generator(degree: usize) -> Vec<u8> {
    // Returns coefficients of (x - a^0)(x - a^1)...(x - a^{degree-1}) excluding the leading 1.
    let mut poly = vec![0u8; degree];
    poly[degree - 1] = 1;
    let mut root = 1u8;
    for _ in 0..degree {
        for j in 0..degree {
            poly[j] = gf_mul(poly[j], root);
            if j + 1 < degree {
                poly[j] ^= poly[j + 1];
            }
        }
        root = gf_mul(root, 2);
    }
    poly
}

fn rs_remainder(data: &[u8], gpoly: &[u8]) -> Vec<u8> {
    let degree = gpoly.len();
    let mut rem = vec![0u8; degree];
    for &b in data {
        let factor = b ^ rem[0];
        rem.rotate_left(1);
        rem[degree - 1] = 0;
        for (r, &g) in rem.iter_mut().zip(gpoly.iter()) {
            *r ^= gf_mul(g, factor);
        }
    }
    rem
}

fn interleave_with_ec(data: &[u8], spec: &VersionSpec) -> Vec<bool> {
    let gpoly = rs_generator(spec.ec_per_block);
    let mut data_blocks: Vec<&[u8]> = Vec::with_capacity(spec.g1_blocks + spec.g2_blocks);
    let mut ec_blocks: Vec<Vec<u8>> = Vec::with_capacity(spec.g1_blocks + spec.g2_blocks);
    let mut offset = 0usize;

    for _ in 0..spec.g1_blocks {
        let blk = &data[offset..offset + spec.g1_data];
        offset += spec.g1_data;
        ec_blocks.push(rs_remainder(blk, &gpoly));
        data_blocks.push(blk);
    }
    for _ in 0..spec.g2_blocks {
        let blk = &data[offset..offset + spec.g2_data];
        offset += spec.g2_data;
        ec_blocks.push(rs_remainder(blk, &gpoly));
        data_blocks.push(blk);
    }

    let max_data = spec.g1_data.max(spec.g2_data);
    let mut stream = Vec::with_capacity((data.len() + ec_blocks.len() * spec.ec_per_block) * 8);
    for i in 0..max_data {
        for blk in &data_blocks {
            if let Some(&byte) = blk.get(i) {
                push_bits(&mut stream, byte as usize, 8);
            }
        }
    }
    for i in 0..spec.ec_per_block {
        for ec in &ec_blocks {
            push_bits(&mut stream, ec[i] as usize, 8);
        }
    }
    stream
}

fn set_fn(size: usize, modules: &mut [bool], is_fn: &mut [bool], r: usize, c: usize, dark: bool) {
    let idx = r * size + c;
    modules[idx] = dark;
    is_fn[idx] = true;
}

fn draw_finder(size: usize, modules: &mut [bool], is_fn: &mut [bool], top: usize, left: usize) {
    for dr in -1i32..=7 {
        for dc in -1i32..=7 {
            let r = top as i32 + dr;
            let c = left as i32 + dc;
            if r < 0 || c < 0 || r >= size as i32 || c >= size as i32 {
                continue;
            }
            let dist = (dr - 3).abs().max((dc - 3).abs());
            let dark = dist != 2 && dist != 4;
            set_fn(size, modules, is_fn, r as usize, c as usize, dark);
        }
    }
}

fn draw_alignment(size: usize, modules: &mut [bool], is_fn: &mut [bool], cr: usize, cc: usize) {
    for dr in -2i32..=2 {
        for dc in -2i32..=2 {
            let dist = dr.abs().max(dc.abs());
            let dark = dist != 1;
            set_fn(size, modules, is_fn, (cr as i32 + dr) as usize, (cc as i32 + dc) as usize, dark);
        }
    }
}

fn draw_function_patterns(spec: &VersionSpec, size: usize, modules: &mut [bool], is_fn: &mut [bool]) {
    // Timing patterns
    for i in 0..size {
        let dark = i % 2 == 0;
        set_fn(size, modules, is_fn, 6, i, dark);
        set_fn(size, modules, is_fn, i, 6, dark);
    }

    // 3 Finder patterns + separators
    draw_finder(size, modules, is_fn, 0, 0);
    draw_finder(size, modules, is_fn, 0, size - 7);
    draw_finder(size, modules, is_fn, size - 7, 0);

    // Alignment patterns
    let n = spec.align.len();
    for i in 0..n {
        for j in 0..n {
            if (i == 0 && j == 0) || (i == 0 && j + 1 == n) || (i + 1 == n && j == 0) {
                continue;
            }
            draw_alignment(size, modules, is_fn, spec.align[i], spec.align[j]);
        }
    }

    // Reserve format info areas + fixed dark module
    draw_format_bits(size, 0, modules);
    for i in 0..=5 {
        is_fn[8 * size + i] = true;
        is_fn[(size - 1 - i) * size + 8] = true;
        is_fn[i * size + 8] = true;
        is_fn[8 * size + (size - 1 - i)] = true;
    }
    is_fn[8 * size + 7] = true;
    is_fn[8 * size + 8] = true;
    is_fn[7 * size + 8] = true;
    is_fn[(size - 7) * size + 8] = true;
    is_fn[(size - 8) * size + 8] = true;
    modules[(size - 8) * size + 8] = true; // Fixed dark module
    is_fn[8 * size + (size - 8)] = true;
    is_fn[8 * size + (size - 7)] = true;

    // Version info blocks (Version 7+)
    if spec.version >= 7 {
        let bits = version_info_bits(spec.version);
        for i in 0..18usize {
            let dark = ((bits >> i) & 1) != 0;
            let a = size - 11 + (i % 3);
            let b = i / 3;
            set_fn(size, modules, is_fn, b, a, dark);
            set_fn(size, modules, is_fn, a, b, dark);
        }
    }
}

fn format_info_bits(mask: u8) -> u16 {
    // ECC Level L = 0b01
    let data: u16 = (0b01 << 3) | (mask as u16 & 0b111);
    let mut rem = data << 10;
    for i in (0..5).rev() {
        if ((rem >> (i + 10)) & 1) != 0 {
            rem ^= 0x537 << i;
        }
    }
    ((data << 10) | rem) ^ 0x5412
}

fn version_info_bits(version: u8) -> u32 {
    let v = version as u32;
    let mut rem = v << 12;
    for i in (0..6).rev() {
        if ((rem >> (i + 12)) & 1) != 0 {
            rem ^= 0x1F25 << i;
        }
    }
    (v << 12) | rem
}

fn draw_format_bits(size: usize, mask: u8, modules: &mut [bool]) {
    let bits = format_info_bits(mask);
    let bit = |pos: u32| -> bool { ((bits >> pos) & 1) != 0 };

    // Copy 1: around top-left finder (bit 14 -> bit 0)
    for i in 0..6usize {
        modules[8 * size + i] = bit(14 - i as u32);
    }
    modules[8 * size + 7] = bit(8);
    modules[8 * size + 8] = bit(7);
    modules[7 * size + 8] = bit(6);
    for i in 0..6usize {
        modules[(5 - i) * size + 8] = bit(5 - i as u32);
    }

    // Copy 2: bottom-left (bits 14..=8) + dark module + top-right (bits 7..=0)
    for i in 0..7usize {
        modules[(size - 1 - i) * size + 8] = bit(14 - i as u32);
    }
    modules[(size - 8) * size + 8] = true;
    for i in 0..8usize {
        modules[8 * size + (size - 8 + i)] = bit(7 - i as u32);
    }
}

fn place_data_bits(size: usize, bits: &[bool], modules: &mut [bool], is_fn: &[bool]) {
    let mut idx = 0usize;
    let mut right = (size as i32) - 1;
    let mut upward = true;
    while right >= 1 {
        if right == 6 {
            right = 5;
        }
        for step in 0..size {
            let r = if upward { size - 1 - step } else { step };
            for dx in 0..2 {
                let c = (right - dx) as usize;
                let pos = r * size + c;
                if !is_fn[pos] {
                    modules[pos] = bits.get(idx).copied().unwrap_or(false);
                    idx += 1;
                }
            }
        }
        upward = !upward;
        right -= 2;
    }
}

fn apply_mask(size: usize, mask: u8, modules: &mut [bool], is_fn: &[bool]) {
    for r in 0..size {
        for c in 0..size {
            let pos = r * size + c;
            if is_fn[pos] {
                continue;
            }
            let invert = match mask {
                0 => (r + c) % 2 == 0,
                1 => r % 2 == 0,
                2 => c % 3 == 0,
                3 => (r + c) % 3 == 0,
                4 => ((r / 2) + (c / 3)) % 2 == 0,
                5 => ((r * c) % 2) + ((r * c) % 3) == 0,
                6 => (((r * c) % 2) + ((r * c) % 3)) % 2 == 0,
                7 => (((r + c) % 2) + ((r * c) % 3)) % 2 == 0,
                _ => false,
            };
            if invert {
                modules[pos] = !modules[pos];
            }
        }
    }
}

fn penalty_score(size: usize, modules: &[bool]) -> u32 {
    let get = |r: usize, c: usize| modules[r * size + c];
    let mut score = 0u32;

    // Rule 1: 5+ consecutive same-colored modules in rows and columns
    for r in 0..size {
        let mut run = 1u32;
        for c in 1..size {
            if get(r, c) == get(r, c - 1) {
                run += 1;
                if run == 5 {
                    score += 3;
                } else if run > 5 {
                    score += 1;
                }
            } else {
                run = 1;
            }
        }
    }
    for c in 0..size {
        let mut run = 1u32;
        for r in 1..size {
            if get(r, c) == get(r - 1, c) {
                run += 1;
                if run == 5 {
                    score += 3;
                } else if run > 5 {
                    score += 1;
                }
            } else {
                run = 1;
            }
        }
    }

    // Rule 2: 2x2 same-colored blocks
    for r in 0..size - 1 {
        for c in 0..size - 1 {
            let v = get(r, c);
            if v == get(r, c + 1) && v == get(r + 1, c) && v == get(r + 1, c + 1) {
                score += 3;
            }
        }
    }

    // Rule 3: finder-like 1:1:3:1:1 patterns flanked by 4 light modules
    let pat_a = [true, false, true, true, true, false, true, false, false, false, false];
    let pat_b = [false, false, false, false, true, false, true, true, true, false, true];
    for r in 0..size {
        for c in 0..=size.saturating_sub(11) {
            if (0..11).all(|k| get(r, c + k) == pat_a[k]) || (0..11).all(|k| get(r, c + k) == pat_b[k]) {
                score += 40;
            }
        }
    }
    for c in 0..size {
        for r in 0..=size.saturating_sub(11) {
            if (0..11).all(|k| get(r + k, c) == pat_a[k]) || (0..11).all(|k| get(r + k, c) == pat_b[k]) {
                score += 40;
            }
        }
    }

    // Rule 4: balance of dark modules
    let dark = modules.iter().filter(|&&b| b).count();
    let total = size * size;
    let pct = (dark * 100) / total;
    let diff = pct.abs_diff(50) / 5;
    score += (diff as u32) * 10;

    score
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_and_version_bch_bits_match_iso_spec() {
        // Known ISO/IEC 18004 Annex C/D values:
        assert_eq!(format_info_bits(0), 0b111011111000100); // Level L, Mask 0
        assert_eq!(format_info_bits(1), 0b111001011110011); // Level L, Mask 1
        assert_eq!(format_info_bits(2), 0b111110110101010); // Level L, Mask 2
        assert_eq!(version_info_bits(7), 0x07C94);
        assert_eq!(version_info_bits(10), 0x0A4D3);
    }

    #[test]
    fn encodes_short_and_whatsapp_length_payloads_to_svg_and_unicode() {
        let small = encode("https://lessstrict.com").unwrap();
        assert_eq!(small.version, 2);
        assert_eq!(small.size, 25);
        // Top-left finder core (3,3) is dark, separator (0,7) is light, fixed dark module (size-8,8) is dark.
        assert!(small.get(3, 3));
        assert!(!small.get(0, 7));
        assert!(small.get(small.size - 8, 8));

        // Typical WhatsApp multi-device QR payload (~195 bytes)
        let wa = format!("2@{},{},{},{},1", "A".repeat(60), "B".repeat(44), "C".repeat(44), "D".repeat(38));
        let mat = encode(&wa).unwrap();
        assert!(mat.version >= 8 && mat.version <= 11, "version={}", mat.version);
        assert_eq!(mat.size, 17 + 4 * mat.version as usize);

        // Real Baileys v7 WhatsApp multi-device QR payload (278 bytes -> Version 11)
        let wa_real = "https://wa.me/settings/linked_devices#2@QOksZhuXAtKTjD2aaJ3IBT62+rdThnv3Lt8Eb44IPEoMU+im5dmG7huCm0zFrUH+cptQi8XIrfadgKMdC4OkryxvCcxUmg7x2t0=,Jr+Sr+SdcWt842jGQYHN5DKp3/zJdM7P4aXU+4SOqxM=,xNPlgKeFEu9fu1hnrSJf0uOlg5O1x5ZCDcrtVKiQymI=,6O5Z7K4yvI6XUAj/Dx8YNU1X9rtWEx7ht8vmSVdpwM0=,9";
        let wa_mat = encode(wa_real).unwrap();
        assert_eq!(wa_mat.version, 11);
        assert_eq!(wa_mat.size, 61);

        let svg = mat.to_svg(4);
        assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>"));
        assert!(svg.contains("viewBox=\"0 0 "));
        assert!(!svg.contains("<script"));

        let term = mat.to_unicode();
        assert!(term.lines().count() >= mat.size / 2);
        assert!(term.contains('█') && term.contains('▀'));
    }

    #[test]
    fn reed_solomon_remainder_matches_iso_v1_m_example() {
        // Classic ISO 18004 V1-M "HELLO WORLD" data codewords -> known EC codewords.
        let data = [32, 91, 11, 120, 209, 114, 220, 77, 67, 64, 236, 17, 236, 17, 236, 17];
        let gpoly = rs_generator(10);
        let ec = rs_remainder(&data, &gpoly);
        assert_eq!(ec, vec![196, 35, 39, 119, 235, 215, 231, 226, 93, 23]);
    }
}
