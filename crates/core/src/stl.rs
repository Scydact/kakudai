// Copied from revit2print (https://github.com/Scydact/revit2print), AGPL-3.0-or-later.
//! Streaming binary STL reader. Feed bytes in any chunk size; the callback
//! gets one triangle (9 floats, 3 vertices) at a time. Nothing is kept.

pub struct StlStream {
    pos: u64,
    pub n_tris: u32,
    buf: [u8; 50],
    blen: usize,
    hdr: [u8; 84],
}

impl Default for StlStream {
    fn default() -> Self {
        Self::new()
    }
}

impl StlStream {
    pub fn new() -> Self {
        StlStream { pos: 0, n_tris: 0, buf: [0; 50], blen: 0, hdr: [0; 84] }
    }

    /// True once the whole declared triangle count was read.
    pub fn done(&self) -> bool {
        self.pos >= 84 && self.pos == 84 + 50 * self.n_tris as u64
    }

    pub fn feed(&mut self, mut data: &[u8], f: &mut dyn FnMut(&[f32; 9])) {
        // header
        while self.pos < 84 && !data.is_empty() {
            let take = ((84 - self.pos) as usize).min(data.len());
            self.hdr[self.pos as usize..self.pos as usize + take].copy_from_slice(&data[..take]);
            self.pos += take as u64;
            data = &data[take..];
            if self.pos == 84 {
                self.n_tris = u32::from_le_bytes(self.hdr[80..84].try_into().unwrap());
            }
        }
        // finish a partial record
        if self.blen > 0 {
            let take = (50 - self.blen).min(data.len());
            self.buf[self.blen..self.blen + take].copy_from_slice(&data[..take]);
            self.blen += take;
            data = &data[take..];
            self.pos += take as u64;
            if self.blen == 50 {
                let b = self.buf;
                emit(&b, f);
                self.blen = 0;
            }
        }
        let mut ch = data.chunks_exact(50);
        for r in &mut ch {
            emit(r, f);
        }
        let rest = ch.remainder();
        self.pos += (data.len() - rest.len()) as u64;
        self.buf[..rest.len()].copy_from_slice(rest);
        self.blen = rest.len();
        self.pos += rest.len() as u64;
    }
}

#[inline]
fn emit(r: &[u8], f: &mut dyn FnMut(&[f32; 9])) {
    let mut t = [0f32; 9];
    for (i, x) in t.iter_mut().enumerate() {
        let o = 12 + 4 * i;
        *x = f32::from_le_bytes([r[o], r[o + 1], r[o + 2], r[o + 3]]);
    }
    f(&t);
}

/// Pass 1: bounding box (needed by the welder's quantisation).
#[derive(Clone, Copy, Debug)]
pub struct Bounds {
    pub lo: [f32; 3],
    pub hi: [f32; 3],
}

impl Default for Bounds {
    fn default() -> Self {
        Bounds { lo: [f32::INFINITY; 3], hi: [f32::NEG_INFINITY; 3] }
    }
}

impl Bounds {
    #[inline]
    pub fn add(&mut self, t: &[f32; 9]) {
        for v in 0..3 {
            for k in 0..3 {
                let x = t[3 * v + k];
                if x < self.lo[k] {
                    self.lo[k] = x;
                }
                if x > self.hi[k] {
                    self.hi[k] = x;
                }
            }
        }
    }
}

/// Binary or ASCII STL, chosen from the first bytes and the total size
/// (binary when 84 + 50 n == size, ASCII when it starts with "solid").
pub struct StlReader {
    size: u64,
    head: Vec<u8>,
    mode: u8, // 0 unknown, 1 binary, 2 ascii
    bin: StlStream,
    line: Vec<u8>,
    vbuf: [f32; 9],
    nv: usize,
    pub n_tris: u64,
}

impl StlReader {
    pub fn new(size: u64) -> Self {
        StlReader { size, head: vec![], mode: 0, bin: StlStream::new(), line: vec![], vbuf: [0.0; 9], nv: 0, n_tris: 0 }
    }

    pub fn is_ascii(&self) -> bool {
        self.mode == 2
    }

    pub fn feed(&mut self, data: &[u8], f: &mut dyn FnMut(&[f32; 9])) {
        if self.mode == 0 {
            self.head.extend_from_slice(data);
            if self.head.len() < 84 && (self.head.len() as u64) < self.size {
                return;
            }
            let h = std::mem::take(&mut self.head);
            let n = if h.len() >= 84 { u32::from_le_bytes(h[80..84].try_into().unwrap()) as u64 } else { 0 };
            let starts_solid = h.len() >= 5 && h[..5].eq_ignore_ascii_case(b"solid");
            self.mode = if h.len() >= 84 && 84 + 50 * n == self.size { 1 } else if starts_solid { 2 } else { 1 };
            return self.feed_mode(&h, f);
        }
        self.feed_mode(data, f)
    }

    fn feed_mode(&mut self, data: &[u8], f: &mut dyn FnMut(&[f32; 9])) {
        if self.mode == 1 {
            let mut cnt = 0u64;
            self.bin.feed(data, &mut |t| {
                cnt += 1;
                f(t)
            });
            self.n_tris += cnt;
            return;
        }
        let mut start = 0;
        for (i, &b) in data.iter().enumerate() {
            if b == b'\n' {
                if self.line.is_empty() {
                    self.ascii_line_slice(&data[start..i], f);
                } else {
                    self.line.extend_from_slice(&data[start..i]);
                    let l = std::mem::take(&mut self.line);
                    self.ascii_line_slice(&l, f);
                }
                start = i + 1;
            }
        }
        self.line.extend_from_slice(&data[start..]);
    }

    /// Call after the last chunk (flushes an ASCII last line without newline).
    pub fn finish(&mut self, f: &mut dyn FnMut(&[f32; 9])) {
        if self.mode == 0 && !self.head.is_empty() {
            let h = std::mem::take(&mut self.head);
            self.mode = if h.len() >= 5 && h[..5].eq_ignore_ascii_case(b"solid") { 2 } else { 1 };
            self.feed_mode(&h, f);
        }
        if self.mode == 2 && !self.line.is_empty() {
            let l = std::mem::take(&mut self.line);
            self.ascii_line_slice(&l, f);
        }
    }

    fn ascii_line_slice(&mut self, l: &[u8], f: &mut dyn FnMut(&[f32; 9])) {
        let s = match std::str::from_utf8(l) {
            Ok(s) => s.trim(),
            Err(_) => return,
        };
        let mut it = s.split_ascii_whitespace();
        if it.next() != Some("vertex") {
            if s.starts_with("endfacet") {
                self.nv = 0;
            }
            return;
        }
        if self.nv < 3 {
            for k in 0..3 {
                self.vbuf[3 * self.nv + k] = it.next().and_then(|x| x.parse().ok()).unwrap_or(0.0);
            }
            self.nv += 1;
            if self.nv == 3 {
                f(&self.vbuf);
                self.n_tris += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ascii_split_chunks() {
        let s = b"solid x\nfacet normal 0 0 1\n outer loop\n  vertex 0 0 0\n  vertex 1 0 0\n  vertex 0 1 0\n endloop\nendfacet\nendsolid x\n";
        for cut in [1usize, 7, 40, 90] {
            let mut r = StlReader::new(s.len() as u64);
            let mut got = vec![];
            r.feed(&s[..cut], &mut |t| got.push(*t));
            r.feed(&s[cut..], &mut |t| got.push(*t));
            r.finish(&mut |t| got.push(*t));
            assert_eq!(got.len(), 1, "cut {cut}");
            assert_eq!(got[0][3], 1.0);
        }
    }
}
