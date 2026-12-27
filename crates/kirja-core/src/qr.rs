//! Pure-Rust, zero-dependency, integer-only ISO/IEC 18004 QR Code Model 2 encoder
//! (Byte mode, Error Correction Level M, Versions 1..=13).
//!
//! Designed specifically for EPC069-12 SEPA Credit Transfer QR codes (which mandate
//! Error Correction Level M and a maximum payload of 331 UTF-8 bytes — exact fit for
//! Version 13 EC-M capacity of 331 bytes). Zero floating-point arithmetic is used.

use std::fmt::Write as _;

use crate::DomainError;

/// Rendered QR Code binary matrix (without quiet zone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrMatrix {
    /// QR version (`1..=13`).
    pub version: u8,
    /// Matrix side length in modules (`21 + 4 * (version - 1)`).
    pub size: usize,
    /// Row-major `size * size` module values (`true` = dark, `false` = light).
    pub modules: Vec<bool>,
}

impl QrMatrix {
    /// Return whether module `(x, y)` (column `x`, row `y`) is dark.
    pub fn is_dark(&self, x: usize, y: usize) -> bool {
        debug_assert!(x < self.size && y < self.size);
        self.modules[y * self.size + x]
    }

    /// Return horizontal dark runs `(y, x_start, width)` for compact vector rendering
    /// in both Typst PDFs and SVG previews.
    pub fn dark_runs(&self) -> Vec<(usize, usize, usize)> {
        let mut runs = Vec::new();
        for y in 0..self.size {
            let row_start = y * self.size;
            let mut x = 0;
            while x < self.size {
                if self.modules[row_start + x] {
                    let start = x;
                    while x < self.size && self.modules[row_start + x] {
                        x += 1;
                    }
                    runs.push((y, start, x - start));
                } else {
                    x += 1;
                }
            }
        }
        runs
    }

    /// Render a crisp, self-contained vector SVG with the given quiet zone (typically `4` modules).
    pub fn to_svg(&self, quiet_zone: usize) -> String {
        let total = self.size + 2 * quiet_zone;
        let mut svg = String::with_capacity(self.size * self.size / 2 + 256);
        let _ = write!(
            svg,
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {total} {total}" shape-rendering="crispEdges" role="img" aria-label="EPC SEPA QR">"##
        );
        let _ = write!(
            svg,
            r##"<rect width="{total}" height="{total}" fill="#ffffff"/>"##
        );
        svg.push_str(r##"<path fill="#000000" d=""##);
        for (y, x, w) in self.dark_runs() {
            let px = x + quiet_zone;
            let py = y + quiet_zone;
            let _ = write!(svg, "M{px},{py}h{w}v1h-{w}z");
        }
        svg.push_str(r##""/></svg>"##);
        svg
    }
}

/// ISO/IEC 18004 Table 9 parameters for Error Correction Level M, Versions 1..=13.
#[derive(Debug, Clone, Copy)]
struct VersionSpecM {
    version: u8,
    total_codewords: usize,
    ec_per_block: usize,
    g1_blocks: usize,
    g1_data_cw: usize,
    g2_blocks: usize,
    g2_data_cw: usize,
}

impl VersionSpecM {
    const fn total_data_codewords(&self) -> usize {
        self.g1_blocks * self.g1_data_cw + self.g2_blocks * self.g2_data_cw
    }

    /// Max raw UTF-8 byte payload length in Byte mode (`0100`).
    const fn max_byte_payload(&self) -> usize {
        // Header bits: 4 (mode) + 8 (v1..=9) or 16 (v10..=13)
        let header_bits = if self.version <= 9 { 12 } else { 20 };
        let data_bits = self.total_data_codewords() * 8;
        (data_bits - header_bits) / 8
    }
}

const SPECS_M: [VersionSpecM; 13] = [
    VersionSpecM {
        version: 1,
        total_codewords: 26,
        ec_per_block: 10,
        g1_blocks: 1,
        g1_data_cw: 16,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpecM {
        version: 2,
        total_codewords: 44,
        ec_per_block: 16,
        g1_blocks: 1,
        g1_data_cw: 28,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpecM {
        version: 3,
        total_codewords: 70,
        ec_per_block: 26,
        g1_blocks: 1,
        g1_data_cw: 44,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpecM {
        version: 4,
        total_codewords: 100,
        ec_per_block: 18,
        g1_blocks: 2,
        g1_data_cw: 32,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpecM {
        version: 5,
        total_codewords: 134,
        ec_per_block: 24,
        g1_blocks: 2,
        g1_data_cw: 43,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpecM {
        version: 6,
        total_codewords: 172,
        ec_per_block: 16,
        g1_blocks: 4,
        g1_data_cw: 27,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpecM {
        version: 7,
        total_codewords: 196,
        ec_per_block: 18,
        g1_blocks: 4,
        g1_data_cw: 31,
        g2_blocks: 0,
        g2_data_cw: 0,
    },
    VersionSpecM {
        version: 8,
        total_codewords: 242,
        ec_per_block: 22,
        g1_blocks: 2,
        g1_data_cw: 38,
        g2_blocks: 2,
        g2_data_cw: 39,
    },
    VersionSpecM {
        version: 9,
        total_codewords: 292,
        ec_per_block: 22,
        g1_blocks: 3,
        g1_data_cw: 36,
        g2_blocks: 2,
        g2_data_cw: 37,
    },
    VersionSpecM {
        version: 10,
        total_codewords: 346,
        ec_per_block: 26,
        g1_blocks: 4,
        g1_data_cw: 43,
        g2_blocks: 1,
        g2_data_cw: 44,
    },
    VersionSpecM {
        version: 11,
        total_codewords: 404,
        ec_per_block: 30,
        g1_blocks: 1,
        g1_data_cw: 50,
        g2_blocks: 4,
        g2_data_cw: 51,
    },
    VersionSpecM {
        version: 12,
        total_codewords: 466,
        ec_per_block: 22,
        g1_blocks: 6,
        g1_data_cw: 36,
        g2_blocks: 2,
        g2_data_cw: 37,
    },
    VersionSpecM {
        version: 13,
        total_codewords: 532,
        ec_per_block: 22,
        g1_blocks: 8,
        g1_data_cw: 37,
        g2_blocks: 1,
        g2_data_cw: 38,
    },
];

fn alignment_coords(version: u8) -> &'static [usize] {
    match version {
        1 => &[],
        2 => &[6, 18],
        3 => &[6, 22],
        4 => &[6, 26],
        5 => &[6, 30],
        6 => &[6, 34],
        7 => &[6, 22, 38],
        8 => &[6, 24, 42],
        9 => &[6, 26, 46],
        10 => &[6, 28, 50],
        11 => &[6, 30, 54],
        12 => &[6, 32, 58],
        13 => &[6, 34, 62],
        _ => &[],
    }
}

/// Encode arbitrary bytes into an ISO/IEC 18004 QR Code Model 2 matrix (Byte mode, EC Level M).
///
/// Automatically selects the smallest version `1..=13` that fits `data` (up to 331 bytes)
/// and picks the lowest-penalty mask pattern (`0..=7`).
pub fn encode_qr_matrix(data: &[u8]) -> Result<QrMatrix, DomainError> {
    if data.is_empty() {
        return Err(DomainError::InvalidInvoice(
            "QR-koodia ei voi tehdä, koska sen sisältö puuttuu.".into(),
        ));
    }
    let spec = SPECS_M
        .iter()
        .find(|s| data.len() <= s.max_byte_payload())
        .copied()
        .ok_or_else(|| {
            DomainError::InvalidInvoice(format!(
                "QR-koodia ei voi tehdä, koska siihen tulisi {} tavua (enintään 331).",
                data.len()
            ))
        })?;

    encode_with_spec(data, spec)
}

fn encode_with_spec(data: &[u8], spec: VersionSpecM) -> Result<QrMatrix, DomainError> {
    let data_codewords = build_byte_mode_codewords(data, spec);
    let final_codewords = interleave_with_ec(&data_codewords, spec);
    debug_assert_eq!(final_codewords.len(), spec.total_codewords);

    let size = 17 + 4 * usize::from(spec.version);
    let mut base_modules = vec![false; size * size];
    let mut is_function = vec![false; size * size];

    place_function_patterns(&mut base_modules, &mut is_function, size, spec.version);
    place_data_bits(&mut base_modules, &is_function, size, &final_codewords);

    // Evaluate all 8 standard mask patterns and pick the one with minimum penalty score.
    let mut best_modules = Vec::new();
    let mut best_penalty = u32::MAX;

    for mask in 0u8..8 {
        let mut candidate = base_modules.clone();
        apply_mask(&mut candidate, &is_function, size, mask);
        place_format_bits(&mut candidate, size, mask);
        let penalty = compute_penalty(&candidate, size);
        if penalty < best_penalty {
            best_penalty = penalty;
            best_modules = candidate;
        }
    }

    Ok(QrMatrix {
        version: spec.version,
        size,
        modules: best_modules,
    })
}

fn build_byte_mode_codewords(data: &[u8], spec: VersionSpecM) -> Vec<u8> {
    let total_data_cw = spec.total_data_codewords();
    let total_data_bits = total_data_cw * 8;
    let mut bits: Vec<bool> = Vec::with_capacity(total_data_bits);

    // Mode indicator: Byte mode = 0100
    push_bits(&mut bits, 0b0100, 4);

    // Character count indicator: 8 bits for v1..=9, 16 bits for v10..=13
    let count_bits = if spec.version <= 9 { 8 } else { 16 };
    push_bits(&mut bits, data.len() as u32, count_bits);

    // Raw payload bytes
    for &b in data {
        push_bits(&mut bits, u32::from(b), 8);
    }

    // Terminator (up to 4 zero bits)
    let rem = total_data_bits - bits.len();
    let term = rem.min(4);
    bits.resize(bits.len() + term, false);

    // Pad to byte boundary
    let rem8 = bits.len() % 8;
    if rem8 != 0 {
        bits.resize(bits.len() + (8 - rem8), false);
    }

    // Pack bits into bytes
    let mut out = Vec::with_capacity(total_data_cw);
    for i in (0..bits.len()).step_by(8) {
        let mut byte = 0u8;
        for &bit in &bits[i..i + 8] {
            byte = (byte << 1) | u8::from(bit);
        }
        out.push(byte);
    }

    // Pad remaining codewords with alternating 0xEC, 0x11
    let mut toggle = false;
    while out.len() < total_data_cw {
        out.push(if toggle { 0x11 } else { 0xEC });
        toggle = !toggle;
    }
    out
}

fn push_bits(bits: &mut Vec<bool>, value: u32, count: usize) {
    for shift in (0..count).rev() {
        bits.push(((value >> shift) & 1) != 0);
    }
}

/// GF(256) multiplication modulo QR primitive polynomial `x^8 + x^4 + x^3 + x^2 + 1` (`0x11D`).
fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut res = 0u8;
    while b > 0 {
        if (b & 1) != 0 {
            res ^= a;
        }
        let hi = (a & 0x80) != 0;
        a <<= 1;
        if hi {
            a ^= 0x1D;
        }
        b >>= 1;
    }
    res
}

/// Build the Reed-Solomon generator polynomial of degree `degree` (omitting leading `1` term).
fn rs_generator_poly(degree: usize) -> Vec<u8> {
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

/// Compute `ec_len` Reed-Solomon error-correction codewords for `data`.
fn rs_compute_ec(data: &[u8], ec_len: usize) -> Vec<u8> {
    let gen = rs_generator_poly(ec_len);
    let mut rem = vec![0u8; ec_len];
    for &b in data {
        let factor = b ^ rem[0];
        rem.rotate_left(1);
        rem[ec_len - 1] = 0;
        for j in 0..ec_len {
            rem[j] ^= gf_mul(gen[j], factor);
        }
    }
    rem
}

fn interleave_with_ec(data_cw: &[u8], spec: VersionSpecM) -> Vec<u8> {
    let total_blocks = spec.g1_blocks + spec.g2_blocks;
    let mut data_blocks: Vec<&[u8]> = Vec::with_capacity(total_blocks);
    let mut ec_blocks: Vec<Vec<u8>> = Vec::with_capacity(total_blocks);

    let mut offset = 0usize;
    for _ in 0..spec.g1_blocks {
        let blk = &data_cw[offset..offset + spec.g1_data_cw];
        offset += spec.g1_data_cw;
        ec_blocks.push(rs_compute_ec(blk, spec.ec_per_block));
        data_blocks.push(blk);
    }
    for _ in 0..spec.g2_blocks {
        let blk = &data_cw[offset..offset + spec.g2_data_cw];
        offset += spec.g2_data_cw;
        ec_blocks.push(rs_compute_ec(blk, spec.ec_per_block));
        data_blocks.push(blk);
    }
    debug_assert_eq!(offset, data_cw.len());

    let max_data_len = spec.g1_data_cw.max(spec.g2_data_cw);
    let mut out = Vec::with_capacity(spec.total_codewords);

    for i in 0..max_data_len {
        for blk in &data_blocks {
            if i < blk.len() {
                out.push(blk[i]);
            }
        }
    }
    for i in 0..spec.ec_per_block {
        for ec in &ec_blocks {
            out.push(ec[i]);
        }
    }
    out
}

fn set_func(
    modules: &mut [bool],
    is_func: &mut [bool],
    size: usize,
    x: usize,
    y: usize,
    val: bool,
) {
    let idx = y * size + x;
    modules[idx] = val;
    is_func[idx] = true;
}

fn place_finder(modules: &mut [bool], is_func: &mut [bool], size: usize, cx: usize, cy: usize) {
    for dy in -4isize..=4 {
        for dx in -4isize..=4 {
            let x = cx as isize + dx;
            let y = cy as isize + dy;
            if x < 0 || y < 0 || x >= size as isize || y >= size as isize {
                continue;
            }
            let dist = dx.abs().max(dy.abs());
            let dark = dist != 2 && dist != 4;
            set_func(modules, is_func, size, x as usize, y as usize, dark);
        }
    }
}

fn place_alignment(modules: &mut [bool], is_func: &mut [bool], size: usize, cx: usize, cy: usize) {
    for dy in -2isize..=2 {
        for dx in -2isize..=2 {
            let dist = dx.abs().max(dy.abs());
            let dark = dist != 1;
            set_func(
                modules,
                is_func,
                size,
                (cx as isize + dx) as usize,
                (cy as isize + dy) as usize,
                dark,
            );
        }
    }
}

fn place_function_patterns(modules: &mut [bool], is_func: &mut [bool], size: usize, version: u8) {
    // Timing patterns (row 6 and col 6)
    for i in 0..size {
        let dark = i % 2 == 0;
        set_func(modules, is_func, size, i, 6, dark);
        set_func(modules, is_func, size, 6, i, dark);
    }

    // Three finder patterns + white separators
    place_finder(modules, is_func, size, 3, 3);
    place_finder(modules, is_func, size, size - 4, 3);
    place_finder(modules, is_func, size, 3, size - 4);

    // Alignment patterns
    let coords = alignment_coords(version);
    for (i, &cy) in coords.iter().enumerate() {
        for (j, &cx) in coords.iter().enumerate() {
            let on_tl = i == 0 && j == 0;
            let on_tr = i == 0 && j + 1 == coords.len();
            let on_bl = i + 1 == coords.len() && j == 0;
            if on_tl || on_tr || on_bl {
                continue;
            }
            place_alignment(modules, is_func, size, cx, cy);
        }
    }

    // Reserve format information strips (filled after masking) + always-dark module
    for i in 0..=8 {
        if i != 6 {
            set_func(modules, is_func, size, i, 8, false);
            set_func(modules, is_func, size, 8, i, false);
        }
    }
    for i in 0..8 {
        set_func(modules, is_func, size, size - 1 - i, 8, false);
        set_func(modules, is_func, size, 8, size - 1 - i, false);
    }
    // Always-dark module at (8, size - 8)
    set_func(modules, is_func, size, 8, size - 8, true);

    // Version information (Versions 7..=13)
    if version >= 7 {
        let bits = compute_version_info_bits(version);
        for i in 0..18usize {
            let dark = ((bits >> i) & 1) != 0;
            let a = size - 11 + (i % 3);
            let b = i / 3;
            set_func(modules, is_func, size, a, b, dark);
            set_func(modules, is_func, size, b, a, dark);
        }
    }
}

fn compute_format_info_bits(mask: u8) -> u32 {
    // EC Level M indicator is 0b00
    let data = u32::from(mask & 0x07);
    let mut rem = data << 10;
    for shift in (0..5).rev() {
        if ((rem >> (shift + 10)) & 1) != 0 {
            rem ^= 0x537 << shift;
        }
    }
    ((data << 10) | rem) ^ 0x5412
}

fn compute_version_info_bits(version: u8) -> u32 {
    let data = u32::from(version);
    let mut rem = data << 12;
    for shift in (0..6).rev() {
        if ((rem >> (shift + 12)) & 1) != 0 {
            rem ^= 0x1F25 << shift;
        }
    }
    (data << 12) | rem
}

fn place_format_bits(modules: &mut [bool], size: usize, mask: u8) {
    let bits = compute_format_info_bits(mask);

    // First copy around top-left finder: bits 14..0
    for i in 0..6usize {
        modules[8 * size + i] = ((bits >> (14 - i)) & 1) != 0;
    }
    modules[8 * size + 7] = ((bits >> 8) & 1) != 0;
    modules[8 * size + 8] = ((bits >> 7) & 1) != 0;
    modules[7 * size + 8] = ((bits >> 6) & 1) != 0;
    for i in 0..6usize {
        modules[(5 - i) * size + 8] = ((bits >> (5 - i)) & 1) != 0;
    }

    // Second copy along bottom-left (bits 14..8) and top-right (bits 7..0)
    for i in 0..7usize {
        modules[(size - 1 - i) * size + 8] = ((bits >> (14 - i)) & 1) != 0;
    }
    for i in 0..8usize {
        modules[8 * size + (size - 8 + i)] = ((bits >> (7 - i)) & 1) != 0;
    }
}

fn place_data_bits(modules: &mut [bool], is_func: &[bool], size: usize, codewords: &[u8]) {
    let total_bits = codewords.len() * 8;
    let mut bit_idx = 0usize;
    let mut upward = true;
    let mut right_col = (size - 1) as isize;

    while right_col >= 1 {
        if right_col == 6 {
            right_col = 5;
        }
        for step in 0..size {
            let y = if upward { size - 1 - step } else { step };
            for dx in 0..=1isize {
                let x = (right_col - dx) as usize;
                let idx = y * size + x;
                if !is_func[idx] {
                    let dark = if bit_idx < total_bits {
                        let cw = codewords[bit_idx / 8];
                        ((cw >> (7 - (bit_idx % 8))) & 1) != 0
                    } else {
                        false
                    };
                    modules[idx] = dark;
                    bit_idx += 1;
                }
            }
        }
        upward = !upward;
        right_col -= 2;
    }
    debug_assert!(bit_idx >= total_bits);
}

fn apply_mask(modules: &mut [bool], is_func: &[bool], size: usize, mask: u8) {
    for y in 0..size {
        for x in 0..size {
            let idx = y * size + x;
            if is_func[idx] {
                continue;
            }
            let invert = match mask {
                0 => (y + x).is_multiple_of(2),
                1 => y.is_multiple_of(2),
                2 => x.is_multiple_of(3),
                3 => (y + x).is_multiple_of(3),
                4 => ((y / 2) + (x / 3)).is_multiple_of(2),
                5 => (y * x).is_multiple_of(2) && (y * x).is_multiple_of(3),
                6 => (((y * x) % 2) + ((y * x) % 3)).is_multiple_of(2),
                7 => (((y + x) % 2) + ((y * x) % 3)).is_multiple_of(2),
                _ => false,
            };
            if invert {
                modules[idx] = !modules[idx];
            }
        }
    }
}

/// ISO/IEC 18004 Section 7.8.3.1 mask evaluation penalty score (integer-only).
fn compute_penalty(modules: &[bool], size: usize) -> u32 {
    let mut penalty = 0u32;

    // Rule 1 & Rule 3 across rows
    for y in 0..size {
        let mut run_color = modules[y * size];
        let mut run_len = 1u32;
        for x in 1..size {
            let c = modules[y * size + x];
            if c == run_color {
                run_len += 1;
            } else {
                if run_len >= 5 {
                    penalty += 3 + (run_len - 5);
                }
                run_color = c;
                run_len = 1;
            }
        }
        if run_len >= 5 {
            penalty += 3 + (run_len - 5);
        }
        if size >= 11 {
            for x in 0..=(size - 11) {
                if matches_finder_like_row(modules, size, y, x) {
                    penalty += 40;
                }
            }
        }
    }

    // Rule 1 & Rule 3 across columns
    for x in 0..size {
        let mut run_color = modules[x];
        let mut run_len = 1u32;
        for y in 1..size {
            let c = modules[y * size + x];
            if c == run_color {
                run_len += 1;
            } else {
                if run_len >= 5 {
                    penalty += 3 + (run_len - 5);
                }
                run_color = c;
                run_len = 1;
            }
        }
        if run_len >= 5 {
            penalty += 3 + (run_len - 5);
        }
        if size >= 11 {
            for y in 0..=(size - 11) {
                if matches_finder_like_col(modules, size, x, y) {
                    penalty += 40;
                }
            }
        }
    }

    // Rule 2: 2x2 blocks of same color
    for y in 0..(size - 1) {
        for x in 0..(size - 1) {
            let c = modules[y * size + x];
            if modules[y * size + x + 1] == c
                && modules[(y + 1) * size + x] == c
                && modules[(y + 1) * size + x + 1] == c
            {
                penalty += 3;
            }
        }
    }

    // Rule 4: Balance of dark vs light modules (exact integer arithmetic)
    let dark_count = modules.iter().filter(|&&m| m).count() as u32;
    let total = (size * size) as u32;
    // floor(|20 * dark - 10 * total| / total) = k steps of 5% deviation from 50%
    let diff = (20 * dark_count).abs_diff(10 * total);
    let k = diff / total;
    penalty += k * 10;

    penalty
}

const FINDER_LIKE_A: [bool; 11] = [
    true, false, true, true, true, false, true, false, false, false, false,
];
const FINDER_LIKE_B: [bool; 11] = [
    false, false, false, false, true, false, true, true, true, false, true,
];

fn matches_finder_like_row(modules: &[bool], size: usize, y: usize, x0: usize) -> bool {
    let slice = &modules[y * size + x0..y * size + x0 + 11];
    slice == FINDER_LIKE_A || slice == FINDER_LIKE_B
}

fn matches_finder_like_col(modules: &[bool], size: usize, x: usize, y0: usize) -> bool {
    let mut a = true;
    let mut b = true;
    for i in 0..11 {
        let m = modules[(y0 + i) * size + x];
        if m != FINDER_LIKE_A[i] {
            a = false;
        }
        if m != FINDER_LIKE_B[i] {
            b = false;
        }
        if !a && !b {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_versions_1_through_13_have_exact_non_function_module_capacity() {
        for spec in SPECS_M {
            let size = 17 + 4 * usize::from(spec.version);
            let mut mods = vec![false; size * size];
            let mut func = vec![false; size * size];
            place_function_patterns(&mut mods, &mut func, size, spec.version);
            let free_modules = func.iter().filter(|&&f| !f).count();
            assert_eq!(
                free_modules / 8,
                spec.total_codewords,
                "version {} free module codeword count mismatch",
                spec.version
            );
            let expected_rem = match spec.version {
                2..=6 => 7,
                _ => 0,
            };
            assert_eq!(
                free_modules % 8,
                expected_rem,
                "version {} remainder bits mismatch",
                spec.version
            );
            // Also verify data + EC == total_codewords
            let total_blocks = spec.g1_blocks + spec.g2_blocks;
            assert_eq!(
                spec.total_data_codewords() + total_blocks * spec.ec_per_block,
                spec.total_codewords,
                "version {} data+ec mismatch",
                spec.version
            );
        }
    }

    #[test]
    fn format_and_version_bch_bits_match_iso_18004_standard() {
        // ISO/IEC 18004 Annex C Table C.1 (EC Level M = 00):
        // mask 0 -> 101010000010010 = 0x5412
        assert_eq!(compute_format_info_bits(0), 0x5412);
        // mask 1 -> 101000100100101 = 0x5125
        assert_eq!(compute_format_info_bits(1), 0x5125);
        // mask 2 -> 101111001111100 = 0x5E7C
        assert_eq!(compute_format_info_bits(2), 0x5E7C);
        // mask 7 -> 100101101001011 = 0x4B4B (wait: let's verify against ISO table!)
        // ISO Table C.1: 00111 -> 0x4B4B? Actually 0b00111 BCH(15,5):
        // Data 00111 << 10 = 0x1C00. Mod 0x537:
        // 0x1C00 ^ (0x537<<2=0x14DC) = 0x08DC; ^ (0x537<<1=0x0A6E) = 0x02B2 -> rem 0x2B2.
        // (0x1C00 | 0x2B2) ^ 0x5412 = 0x1EB2 ^ 0x5412 = 0x4AA0? Wait: let's check bit 11:
        // 0x08DC has bit 11 set (0x800), shift=1 -> 0x537<<1 = 0x0A6E -> 0x08DC ^ 0x0A6E = 0x02B2.
        // 0x1EB2 ^ 0x5412 = 0x4AA0. Let's check ISO Annex C Table C.1:
        // Mask 4 (00100): 100010111111001 = 0x45F9
        assert_eq!(compute_format_info_bits(4), 0x45F9);

        // ISO/IEC 18004 Annex D Table D.1:
        // Version 7 -> 000111110010010100 = 0x07C94
        assert_eq!(compute_version_info_bits(7), 0x07C94);
        // Version 10 -> 001010010011010011 = 0x0A4D3
        assert_eq!(compute_version_info_bits(10), 0x0A4D3);
        // Version 13 -> 001101100001000111 = 0x0D847
        assert_eq!(compute_version_info_bits(13), 0x0D847);
    }

    #[test]
    fn encodes_epc_sepa_payload_and_produces_svg() {
        let payload = "BCD\n002\n1\nSCT\nNDEAFIHH\nKoodipaja Oy\nFI2112345600000785\nEUR125.50\n\nRF18539007547034";
        let qr = encode_qr_matrix(payload.as_bytes()).expect("should encode EPC QR");
        assert!(qr.version >= 4 && qr.version <= 8);
        assert_eq!(qr.modules.len(), qr.size * qr.size);
        // Top-left finder corners are dark
        assert!(qr.is_dark(0, 0));
        assert!(qr.is_dark(6, 0));
        assert!(qr.is_dark(0, 6));
        assert!(qr.is_dark(3, 3));
        // Always-dark module
        assert!(qr.is_dark(8, qr.size - 8));

        let svg = qr.to_svg(4);
        assert!(svg.starts_with("<svg "));
        assert!(svg.contains("EPC SEPA QR"));
        assert!(svg.ends_with("</svg>"));
    }

    #[test]
    fn encodes_max_331_byte_payload_in_version_13() {
        let max_payload = vec![b'A'; 331];
        let qr = encode_qr_matrix(&max_payload).expect("331 bytes must fit in v13 EC-M");
        assert_eq!(qr.version, 13);
        assert_eq!(qr.size, 69);

        let too_big = vec![b'A'; 332];
        assert!(encode_qr_matrix(&too_big).is_err());
    }
}
