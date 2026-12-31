//! Builds packages for the tests byte by byte, because a zip crate refuses to write most of what
//! the loader has to refuse.

use std::io::Write;

use flate2::Compression;
use flate2::write::DeflateEncoder;

pub const WINDOW_MANIFEST: &str = r#"
id = "com.alice.jingles"
name = "Jingles"
version = "1.2.0"
author = "Alice"
hostApi = "^1.0.0"
kind = "window"

[ui]
defaultSize = { width = 480, height = 320 }
"#;

pub const HEADLESS_MANIFEST: &str = r#"
id = "com.alice.logger"
name = "Logger"
version = "0.3.0"
author = "Alice"
hostApi = "^1.0.0"
kind = "headless"
"#;

const STORED: u16 = 0;
const DEFLATED: u16 = 8;

#[derive(Clone, PartialEq)]
pub struct TestEntry {
    name: Vec<u8>,
    data: Vec<u8>,
    checksum: u32,
    size: u32,
    method: u16,
    flags: u16,
    mode: u32,
    shares_content: bool,
}

pub fn file(name: impl AsRef<[u8]>, content: impl AsRef<[u8]>) -> TestEntry {
    let content = content.as_ref();
    let mut deflater = DeflateEncoder::new(Vec::new(), Compression::default());
    deflater.write_all(content).unwrap();
    TestEntry {
        method: DEFLATED,
        data: deflater.finish().unwrap(),
        ..stored_file(name, content)
    }
}

pub fn stored_file(name: impl AsRef<[u8]>, content: impl AsRef<[u8]>) -> TestEntry {
    let content = content.as_ref();
    let mut checksum = flate2::Crc::new();
    checksum.update(content);
    TestEntry {
        name: name.as_ref().to_vec(),
        data: content.to_vec(),
        checksum: checksum.sum(),
        size: content.len() as u32,
        method: STORED,
        flags: 0,
        mode: 0o100_644,
        shares_content: false,
    }
}

pub fn folder(name: &str) -> TestEntry {
    stored_file(name, "").with_mode(0o040_755)
}

impl TestEntry {
    /// What the package says the file holds, whatever is in it.
    pub fn with_size(self, size: u32) -> Self {
        TestEntry { size, ..self }
    }

    pub fn with_checksum_of(self, content: &str) -> Self {
        let checksum = stored_file("", content).checksum;
        TestEntry { checksum, ..self }
    }

    pub fn with_mode(self, mode: u32) -> Self {
        TestEntry { mode, ..self }
    }

    pub fn with_method(self, method: u16) -> Self {
        TestEntry { method, ..self }
    }

    pub fn encrypted(self) -> Self {
        TestEntry { flags: 1, ..self }
    }

    /// Leaves the content out, and has the package point at the first file for it.
    pub fn with_content_of_the_first(self) -> Self {
        TestEntry {
            shares_content: true,
            ..self
        }
    }

    pub fn renamed(self, name: impl AsRef<[u8]>) -> Self {
        TestEntry {
            name: name.as_ref().to_vec(),
            ..self
        }
    }

    pub fn inside(self, folder: &str) -> Self {
        let name = [folder.as_bytes(), &self.name].concat();
        self.renamed(name)
    }

    pub fn size(&self) -> u32 {
        self.size
    }

    /// The part that the header in front of the file and the one in the directory have in common.
    fn header(&self) -> Vec<u8> {
        let mut header = Vec::new();
        for field in [20, self.flags, self.method, 0, 0x5821] {
            header.extend(u16::to_le_bytes(field));
        }
        for field in [self.checksum, self.data.len() as u32, self.size] {
            header.extend(field.to_le_bytes());
        }
        for field in [self.name.len() as u16, 0] {
            header.extend(field.to_le_bytes());
        }
        header
    }
}

pub fn package(entries: &[TestEntry]) -> Vec<u8> {
    const MADE_BY_UNIX: [u8; 2] = [20, 3];

    let mut package = Vec::new();
    let mut directory = Vec::new();
    for entry in entries {
        let offset = if entry.shares_content {
            0
        } else {
            package.len() as u32
        };
        if !entry.shares_content {
            package.extend(b"PK\x03\x04");
            package.extend(entry.header());
            package.extend(&entry.name);
            package.extend(&entry.data);
        }

        directory.extend(b"PK\x01\x02");
        directory.extend(MADE_BY_UNIX);
        directory.extend(entry.header());
        directory.extend([0; 6]);
        directory.extend((entry.mode << 16).to_le_bytes());
        directory.extend(offset.to_le_bytes());
        directory.extend(&entry.name);
    }
    let directory_offset = package.len() as u32;
    package.extend(&directory);
    package.extend(b"PK\x05\x06");
    package.extend([0; 4]);
    package.extend((entries.len() as u16).to_le_bytes());
    package.extend((entries.len() as u16).to_le_bytes());
    package.extend((directory.len() as u32).to_le_bytes());
    package.extend(directory_offset.to_le_bytes());
    package.extend([0; 2]);
    package
}

pub fn window_module() -> Vec<TestEntry> {
    vec![
        file("manifest.toml", WINDOW_MANIFEST),
        file("logic.wasm", "the logic"),
        folder("ui/"),
        file("ui/index.js", "the window"),
        file("ui/assets/icon.svg", "the icon"),
    ]
}

pub fn headless_module() -> Vec<TestEntry> {
    vec![
        file("manifest.toml", HEADLESS_MANIFEST),
        file("logic.wasm", "the logic"),
    ]
}

/// A window module with one more entry, or with this one instead of the entry of the same name.
pub fn window_module_with(entry: TestEntry) -> Vec<TestEntry> {
    let mut entries = window_module();
    entries.retain(|other| other.name != entry.name);
    entries.push(entry);
    entries
}
