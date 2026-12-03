// Copied from revit2print (https://github.com/Scydact/revit2print), AGPL-3.0-or-later.
//! Minimal ZIP writer (stored or deflated entries) for 3MF files and in-browser output.

fn crc_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    for (n, e) in t.iter_mut().enumerate() {
        let mut c = n as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB88320 ^ (c >> 1) } else { c >> 1 };
        }
        *e = c;
    }
    t
}

pub fn crc32(data: &[u8]) -> u32 {
    let t = crc_table();
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c = t[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

#[derive(Default)]
pub struct ZipWriter {
    pub buf: Vec<u8>,
    central: Vec<u8>,
    n: u16,
}

impl ZipWriter {
    /// Store `data` uncompressed.
    pub fn add(&mut self, name: &str, data: &[u8]) {
        self.entry(name, data, None);
    }

    /// Deflate `data` (level 1 to 9; 3 is a good speed/size balance).
    pub fn add_deflated(&mut self, name: &str, data: &[u8], level: u8) {
        let c = miniz_oxide::deflate::compress_to_vec(data, level);
        if c.len() < data.len() {
            self.entry(name, data, Some(c));
        } else {
            self.entry(name, data, None);
        }
    }

    fn entry(&mut self, name: &str, data: &[u8], comp: Option<Vec<u8>>) {
        let crc = crc32(data);
        let off = self.buf.len() as u32;
        let nb = name.as_bytes();
        let method: u16 = if comp.is_some() { 8 } else { 0 };
        let body: &[u8] = comp.as_deref().unwrap_or(data);
        let le16 = |v: u16| v.to_le_bytes();
        let le32 = |v: u32| v.to_le_bytes();
        // local header
        self.buf.extend_from_slice(&le32(0x04034b50));
        self.buf.extend_from_slice(&le16(20));
        self.buf.extend_from_slice(&le16(0x0800)); // UTF-8 names
        self.buf.extend_from_slice(&le16(method));
        self.buf.extend_from_slice(&le16(0));
        self.buf.extend_from_slice(&le16(0x21));
        self.buf.extend_from_slice(&le32(crc));
        self.buf.extend_from_slice(&le32(body.len() as u32));
        self.buf.extend_from_slice(&le32(data.len() as u32));
        self.buf.extend_from_slice(&le16(nb.len() as u16));
        self.buf.extend_from_slice(&le16(0));
        self.buf.extend_from_slice(nb);
        self.buf.extend_from_slice(body);
        // central directory entry
        let c = &mut self.central;
        c.extend_from_slice(&le32(0x02014b50));
        c.extend_from_slice(&le16(20));
        c.extend_from_slice(&le16(20));
        c.extend_from_slice(&le16(0x0800));
        c.extend_from_slice(&le16(method));
        c.extend_from_slice(&le16(0));
        c.extend_from_slice(&le16(0x21));
        c.extend_from_slice(&le32(crc));
        c.extend_from_slice(&le32(body.len() as u32));
        c.extend_from_slice(&le32(data.len() as u32));
        c.extend_from_slice(&le16(nb.len() as u16));
        c.extend_from_slice(&[0; 8]); // extra, comment, disk, internal attr
        c.extend_from_slice(&le32(0)); // external attr
        c.extend_from_slice(&le32(off));
        c.extend_from_slice(nb);
        self.n += 1;
    }

    pub fn finish(mut self) -> Vec<u8> {
        let off = self.buf.len() as u32;
        let len = self.central.len() as u32;
        self.buf.extend_from_slice(&self.central);
        self.buf.extend_from_slice(&0x06054b50u32.to_le_bytes());
        self.buf.extend_from_slice(&[0; 4]);
        self.buf.extend_from_slice(&self.n.to_le_bytes());
        self.buf.extend_from_slice(&self.n.to_le_bytes());
        self.buf.extend_from_slice(&len.to_le_bytes());
        self.buf.extend_from_slice(&off.to_le_bytes());
        self.buf.extend_from_slice(&[0; 2]);
        self.buf
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn crc_known() {
        assert_eq!(super::crc32(b"123456789"), 0xCBF43926);
    }
}

#[cfg(test)]
mod file_test {
    /// KAKUDAI_ZIP_OUT=path cargo test -p kakudai-core zip_to_file  (then check with an external unzip)
    #[test]
    fn zip_to_file() {
        let Ok(p) = std::env::var("KAKUDAI_ZIP_OUT") else { return };
        let mut z = super::ZipWriter::default();
        z.add("root/report.json", b"{\"ok\": true}\n");
        z.add("root/parts/P01.stl", &vec![7u8; 100_000]);
        z.add_deflated("root/3d.xml", "<vertex x=\"1.5\"/>".repeat(5000).as_bytes(), 3);
        std::fs::write(p, z.finish()).unwrap();
    }
}
