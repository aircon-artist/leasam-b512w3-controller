//! QR codes, for setting up Wi-Fi from a phone: byte mode, medium error correction, versions
//! 1 to 6 (up to 106 bytes). See ISO/IEC 18004.

use super::canvas::{BLACK, Canvas, Rect, WHITE};

/// Per version: data codewords in all, error-correction codewords per block, blocks.
const VERSIONS: [(usize, usize, usize); 6] = [(16, 10, 1), (28, 16, 1), (44, 26, 1), (64, 18, 2), (86, 24, 2), (108, 16, 4)];
/// The quiet zone scanners need around the code, in modules.
const QUIET: i32 = 4;

pub struct Qr {
    size: usize,
    dark: Vec<bool>,
    /// Finder, timing and alignment patterns and format information: never masked.
    fixed: Vec<bool>,
}

/// `WIFI:` text that phones offer to join, for a WPA2 network.
pub fn wifi_text(ssid: &str, password: &str) -> String {
    let esc = |s: &str| s.chars().flat_map(|c| if r#"\;,:""#.contains(c) { vec!['\\', c] } else { vec![c] }).collect::<String>();
    format!("WIFI:T:WPA;S:{};P:{};;", esc(ssid), esc(password))
}

impl Qr {
    /// None if the text is too long.
    pub fn new(text: &str) -> Option<Self> {
        // The mode and length take 12 bits.
        let version = VERSIONS.iter().position(|v| text.len() + 2 <= v.0)? + 1;
        let size = 17 + 4 * version;
        let mut q = Self { size, dark: vec![false; size * size], fixed: vec![false; size * size] };
        q.patterns(version);
        q.place(&codewords(text.as_bytes(), version));
        // The mask that scanners will find easiest to read.
        let mask = (0..8).min_by_key(|m| {
            q.mask(*m);
            q.format(*m);
            let p = q.penalty();
            q.mask(*m);
            p
        })?;
        q.mask(mask);
        q.format(mask);
        Some(q)
    }

    fn set(&mut self, x: usize, y: usize, dark: bool) {
        self.dark[y * self.size + x] = dark;
        self.fixed[y * self.size + x] = true;
    }

    fn patterns(&mut self, version: usize) {
        let n = self.size;
        for i in 0..n {
            self.set(6, i, i % 2 == 0);
            self.set(i, 6, i % 2 == 0);
        }
        for (cx, cy) in [(3, 3), (n - 4, 3), (3, n - 4)] {
            for y in cy.saturating_sub(4)..(cy + 5).min(n) {
                for x in cx.saturating_sub(4)..(cx + 5).min(n) {
                    let d = x.abs_diff(cx).max(y.abs_diff(cy));
                    self.set(x, y, d != 2 && d != 4);
                }
            }
        }
        if version > 1 {
            let c = n - 7;
            for y in c - 2..=c + 2 {
                for x in c - 2..=c + 2 {
                    self.set(x, y, x.abs_diff(c).max(y.abs_diff(c)) != 1);
                }
            }
        }
        self.format(0); // reserves its place
    }

    fn format(&mut self, mask: u32) {
        // Medium error correction is 0b00, so only the mask is left.
        let mut rem = mask;
        for _ in 0..10 {
            rem = (rem << 1) ^ ((rem >> 9) * 0x537);
        }
        let bits = ((mask << 10) | rem) ^ 0x5412;
        let bit = |i: usize| bits >> i & 1 != 0;
        let n = self.size;
        for i in 0..15 {
            let (x, y) = match i {
                0..=5 => (8, i),
                6 => (8, 7),
                7 => (8, 8),
                8 => (7, 8),
                _ => (14 - i, 8),
            };
            self.set(x, y, bit(i));
            let (x, y) = if i < 8 { (n - 1 - i, 8) } else { (8, n - 15 + i) };
            self.set(x, y, bit(i));
        }
        self.set(8, n - 8, true);
    }

    /// Data goes in two-module columns, from the right, alternately up and down.
    fn place(&mut self, data: &[u8]) {
        let n = self.size;
        let mut bits = data.iter().flat_map(|b| (0..8).rev().map(move |i| b >> i & 1 != 0));
        let mut up = true;
        let mut right = n - 1;
        loop {
            for i in 0..n {
                let y = if up { n - 1 - i } else { i };
                for x in [right, right - 1] {
                    if !self.fixed[y * n + x] {
                        self.dark[y * n + x] = bits.next().unwrap_or(false);
                    }
                }
            }
            up = !up;
            match right {
                1 => break,
                8 => right = 5, // skips the timing column
                _ => right -= 2,
            }
        }
    }

    /// Applies a mask, or removes it again.
    fn mask(&mut self, mask: u32) {
        let n = self.size;
        for y in 0..n {
            for x in 0..n {
                let flip = match mask {
                    0 => (x + y) % 2 == 0,
                    1 => y % 2 == 0,
                    2 => x % 3 == 0,
                    3 => (x + y) % 3 == 0,
                    4 => (x / 3 + y / 2) % 2 == 0,
                    5 => x * y % 2 + x * y % 3 == 0,
                    6 => (x * y % 2 + x * y % 3) % 2 == 0,
                    _ => ((x + y) % 2 + x * y % 3) % 2 == 0,
                };
                self.dark[y * n + x] ^= flip && !self.fixed[y * n + x];
            }
        }
    }

    fn penalty(&self) -> usize {
        let n = self.size;
        let mut p = 0;
        for across in [true, false] {
            for a in 0..n {
                let line: Vec<bool> = (0..n).map(|b| if across { self.dark(b, a) } else { self.dark(a, b) }).collect();
                p += line.chunk_by(|a, b| a == b).filter(|r| r.len() >= 5).map(|r| r.len() - 2).sum::<usize>();
                // Like a finder pattern, with space on one side.
                const F: [bool; 11] = [true, false, true, true, true, false, true, false, false, false, false];
                p += 40 * line.windows(11).filter(|w| **w == F || w.iter().rev().eq(F.iter())).count();
            }
        }
        for y in 1..n {
            for x in 1..n {
                let d = self.dark(x, y);
                p += 3 * usize::from(d == self.dark(x - 1, y) && d == self.dark(x, y - 1) && d == self.dark(x - 1, y - 1));
            }
        }
        let percent = self.dark.iter().filter(|d| **d).count() * 100 / (n * n);
        p + percent.abs_diff(50) / 5 * 10
    }

    pub fn dark(&self, x: usize, y: usize) -> bool {
        self.dark[y * self.size + x]
    }

    /// Draws it as large as fits in `r`, centred, quiet zone included.
    pub fn draw(&self, canvas: &mut Canvas, r: Rect) {
        let n = self.size as i32;
        let m = r.w.min(r.h) / (n + 2 * QUIET);
        let (x0, y0) = (r.x + (r.w - m * n) / 2, r.y + (r.h - m * n) / 2);
        canvas.fill_rect(r, WHITE);
        for y in 0..self.size {
            for x in 0..self.size {
                if self.dark(x, y) {
                    canvas.fill_rect(Rect::new(x0 + x as i32 * m, y0 + y as i32 * m, m, m), BLACK);
                }
            }
        }
    }
}

/// The data and its error correction, blocks interleaved.
fn codewords(text: &[u8], version: usize) -> Vec<u8> {
    let (total, ecc, blocks) = VERSIONS[version - 1];
    // Byte mode (0100), an 8-bit length, the text, then 0000: all shifted by half a byte.
    let mut d = vec![0x40 | (text.len() >> 4) as u8];
    let mut half = text.len() as u8 & 0xF;
    for b in text {
        d.push(half << 4 | b >> 4);
        half = b & 0xF;
    }
    d.push(half << 4);
    for pad in [0xEC, 0x11].into_iter().cycle().take(total - d.len()) {
        d.push(pad);
    }
    let blocks: Vec<&[u8]> = d.chunks(total / blocks).collect();
    let ecs: Vec<Vec<u8>> = blocks.iter().map(|b| remainder(b, ecc)).collect();
    let mut out: Vec<u8> = (0..blocks[0].len()).flat_map(|i| blocks.iter().map(move |b| b[i])).collect();
    out.extend((0..ecc).flat_map(|i| ecs.iter().map(move |e| e[i])));
    out
}

/// Multiplies in GF(256), modulo x⁸+x⁴+x³+x²+1.
fn times(a: u8, b: u8) -> u8 {
    (0..8).rev().fold(0u8, |z, i| (z << 1) ^ ((z >> 7) * 0x1D) ^ ((b >> i & 1) * a))
}

/// The Reed–Solomon error correction for a block.
fn remainder(data: &[u8], n: usize) -> Vec<u8> {
    let mut divisor = vec![0; n];
    divisor[n - 1] = 1;
    let mut root = 1;
    for _ in 0..n {
        for j in 0..n {
            divisor[j] = times(divisor[j], root) ^ divisor.get(j + 1).copied().unwrap_or(0);
        }
        root = times(root, 2);
    }
    let mut rem = vec![0; n];
    for b in data {
        let f = b ^ rem.remove(0);
        rem.push(0);
        for (r, d) in rem.iter_mut().zip(&divisor) {
            *r ^= times(*d, f);
        }
    }
    rem
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_correction_matches_the_standards_example() {
        // ISO/IEC 18004 annex I: "01234567", version 1-M.
        let data = [0x10, 0x20, 0x0C, 0x56, 0x61, 0x80, 0xEC, 0x11, 0xEC, 0x11, 0xEC, 0x11, 0xEC, 0x11, 0xEC, 0x11];
        assert_eq!(remainder(&data, 10), [0xA5, 0x24, 0xD4, 0xC1, 0xED, 0x36, 0xC7, 0x87, 0x2C, 0x55]);
    }

    #[test]
    fn sizes() {
        for (len, size) in [(1, Some(21)), (14, Some(21)), (15, Some(25)), (62, Some(33)), (63, Some(37)), (106, Some(41)), (107, None)] {
            assert_eq!(Qr::new(&"x".repeat(len)).map(|q| q.size), size, "{len}");
        }
    }

    #[test]
    fn wifi_names_are_escaped() {
        assert_eq!(wifi_text("Aircon setup", "abc"), "WIFI:T:WPA;S:Aircon setup;P:abc;;");
        assert_eq!(wifi_text(r#"a;b:c,d\e""#, "p"), r#"WIFI:T:WPA;S:a\;b\:c\,d\\e\";P:p;;"#);
    }

    /// Writes codes as images into `QR_DIR`, with their texts, to check with a real scanner.
    #[test]
    #[ignore = "writes files"]
    fn write_samples() {
        let dir = std::path::PathBuf::from(std::env::var("QR_DIR").unwrap());
        for len in 1..=106 {
            let text: String = (0..len).map(|i| char::from(b'!' + (i * 7 + len) as u8 % 90)).collect();
            let mut c = Canvas::new(400, 400);
            c.fill(WHITE);
            Qr::new(&text).unwrap().draw(&mut c, Rect::new(0, 0, 400, 400));
            let mut pgm = b"P5 400 400 255\n".to_vec();
            pgm.extend_from_slice(c.raw());
            std::fs::write(dir.join(format!("{len}.pgm")), pgm).unwrap();
            std::fs::write(dir.join(format!("{len}.txt")), text).unwrap();
        }
    }
}
