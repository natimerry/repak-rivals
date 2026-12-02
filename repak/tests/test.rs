#![cfg(feature = "default")]
use byteorder::{ReadBytesExt, WriteBytesExt};
use paste::paste;
use repak::{PakBuilder, PakReader, Version, VersionMajor};
use std::borrow::Cow;
use std::io::{self, Cursor, Read, Seek, SeekFrom};

/// A reader that tracks how many times bytes in the inner reader been read. Useful to check read coverage.
#[derive(Debug)]
pub struct ReadCounter<T> {
    inner: T,
    reads: io::Cursor<Vec<u8>>,
}

impl<T> ReadCounter<T> {
    pub fn new(inner: T) -> Self {
        ReadCounter {
            inner,
            reads: Cursor::new(vec![]),
        }
    }
    pub fn new_size(inner: T, size: usize) -> Self {
        ReadCounter {
            inner,
            reads: Cursor::new(vec![0; size]),
        }
    }
    pub fn into_reads(self) -> Vec<u8> {
        self.reads.into_inner()
    }
}

impl<T> Seek for ReadCounter<T>
where
    T: Seek,
{
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        self.reads.seek(style).unwrap();
        self.inner.seek(style)
    }
}

impl<T> Read for ReadCounter<T>
where
    T: Read,
{
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buf);
        if let Ok(read) = read {
            for _ in 0..read {
                let save = self.reads.position();
                let r = match self.reads.read_u8() {
                    Ok(r) => {
                        self.reads.seek(SeekFrom::Current(-1)).unwrap();
                        Ok(r)
                    }
                    Err(ref e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                        // since rust 1.80 read_exact will move cursor position to end of internal
                        // buffer so we have to reset it
                        // ref https://github.com/rust-lang-ci/rust/commit/67b37f5054e4508694b7bd0b766e27f64cbd2d7f
                        self.reads.seek(SeekFrom::Start(save)).unwrap();
                        Ok(0)
                    }
                    Err(e) => Err(e),
                }
                .unwrap();
                self.reads.write_u8(r + 1).unwrap();
            }
        }
        read
    }
}

mod test {
    #[test]
    fn test_read_counter() {
        use byteorder::{ReadBytesExt, LE};
        use std::io::{Cursor, Seek, SeekFrom};

        let source = Cursor::new(vec![1, 2, 3, 4, 5, 6, 7, 8, 9]);
        let mut proxy = super::ReadCounter::new(source);

        proxy.seek(SeekFrom::Start(3)).unwrap();
        proxy.read_u8().unwrap();
        proxy.seek(SeekFrom::Current(-1)).unwrap();
        proxy.read_u8().unwrap();
        proxy.read_u16::<LE>().unwrap();

        assert_eq!(proxy.reads.into_inner(), vec![0, 0, 0, 2, 1, 1]);
    }
}


const MOUNT_POINT: &str = "../mount/point/root/";
const FILES: [(&str, &[u8]); 4] = [
    (
        "directory/nested.txt",
        include_bytes!("pack/root/directory/nested.txt"),
    ),
    ("test.png", include_bytes!("pack/root/test.png")),
    ("test.txt", include_bytes!("pack/root/test.txt")),
    ("zeros.bin", include_bytes!("pack/root/zeros.bin")),
];

fn fixture_files() -> impl Iterator<Item = (&'static str, Cow<'static, [u8]>)> {
    FILES.into_iter().map(|(path, bytes)| {
        // Normalize text references in checkouts created before the LF attribute.
        let contents = if path.ends_with(".txt") {
            Cow::Owned(
                std::str::from_utf8(bytes)
                    .unwrap()
                    .replace("\r\n", "\n")
                    .into_bytes(),
            )
        } else {
            Cow::Borrowed(bytes)
        };
        (path, contents)
    })
}

fn assert_fixture_contents<R: Read + Seek>(pak: &PakReader, reader: &mut R, version: Version) {
    assert_eq!(pak.version(), version);
    assert_eq!(pak.mount_point(), MOUNT_POINT);

    let mut paths = pak.files();
    paths.sort_unstable();
    let expected_paths: Vec<_> = FILES.iter().map(|(path, _)| *path).collect();
    assert_eq!(paths, expected_paths);

    for (path, expected) in fixture_files() {
        let contents = pak.get(path, reader).unwrap();
        assert_eq!(
            contents.as_slice(),
            expected.as_ref(),
            "Incorrect contents for {path}"
        );
    }
}

fn test_read(version: Version, bytes: &[u8]) {
    let mut reader = ReadCounter::new_size(Cursor::new(bytes), bytes.len());
    let pak = PakBuilder::new().reader(&mut reader).unwrap();

    assert!(!pak.encrypted_index());
    assert_fixture_contents(&pak, &mut reader, version);

    // The stock fixtures contain no unread padding.
    assert!(reader.into_reads().iter().all(|&count| count > 0));
}

fn test_write(version: Version, bytes: &[u8]) {
    let original = PakBuilder::new().reader(&mut Cursor::new(bytes)).unwrap();
    let seed = original.path_hash_seed();
    let mut writer = PakBuilder::new().writer(
        Cursor::new(Vec::new()),
        version,
        MOUNT_POINT.into(),
        seed,
    );
    for (path, expected) in fixture_files() {
        writer.write_file(path, false, expected).unwrap();
    }
    let output = writer.write_index().unwrap().into_inner();

    // Rivals writers place a 35-byte trailer before the UnrealPak footer.
    let footer_size = version.size() as usize;
    let footer_start = output.len() - footer_size;
    let stock_footer_start = bytes.len() - footer_size;
    let trailer_start = footer_start - 35;
    assert_eq!(
        &output[trailer_start..trailer_start + 4],
        &[6, 0x12, 0x24, 0x20]
    );
    assert!(
        output[..trailer_start] == bytes[..stock_footer_start],
        "{version:?} writer output differs from the stock data and index"
    );
    assert_eq!(&output[footer_start..], &bytes[stock_footer_start..]);

    let mut reader = Cursor::new(output);
    let pak = PakBuilder::new().reader(&mut reader).unwrap();
    assert_eq!(pak.path_hash_seed(), seed);
    assert!(!pak.encrypted_index());
    assert_fixture_contents(&pak, &mut reader, version);
}

fn data_end(bytes: &[u8], version: Version) -> usize {
    let footer_start = bytes.len() - version.size() as usize;
    let mut footer = Cursor::new(&bytes[footer_start..]);
    if version.version_major() >= VersionMajor::EncryptionKeyGuid {
        footer.set_position(16);
    }
    footer.read_u8().unwrap(); // Encryption flag
    assert_eq!(footer.read_u32::<byteorder::LE>().unwrap(), repak::MAGIC);
    footer.read_u32::<byteorder::LE>().unwrap(); // Major version
    footer.read_u64::<byteorder::LE>().unwrap().try_into().unwrap()
}

fn rewrite_index(pak: PakReader, bytes: &[u8]) -> Vec<u8> {
    let version = pak.version();
    let output = pak
        .into_pakwriter(Cursor::new(bytes.to_vec()))
        .unwrap()
        .write_index()
        .unwrap()
        .into_inner();
    let payload_end = data_end(bytes, version);
    assert_eq!(data_end(&output, version), payload_end);
    assert!(
        output[..payload_end] == bytes[..payload_end],
        "Index rewrite changed stored entries"
    );
    output
}

fn test_rewrite_index(version: Version, bytes: &[u8]) {
    let original = PakBuilder::new().reader(&mut Cursor::new(bytes)).unwrap();
    let seed = original.path_hash_seed();
    let mut reader = Cursor::new(rewrite_index(original, bytes));
    let pak = PakBuilder::new().reader(&mut reader).unwrap();
    assert_eq!(pak.path_hash_seed(), seed);
    assert!(!pak.encrypted_index());
    assert_fixture_contents(&pak, &mut reader, version);
}

fn test_key() -> aes::Aes256 {
    use aes::cipher::KeyInit;
    aes::Aes256::new_from_slice(&[0x2a; 32]).unwrap()
}

#[test]
fn reads_reference_rivals_v5_with_encrypted_index_and_payload() {
    // This V5 fixture contains one 16-byte synthetic file. Its stored bytes and
    // index were encrypted with .NET AES using the Rivals byte ordering and the
    // fixed test key above, independently of PakWriter.
    let bytes: &[u8] = include_bytes!("fixtures/rivals-v5-encrypted.pak");
    assert!(PakBuilder::new().reader(&mut Cursor::new(bytes)).is_err());

    let mut reader = Cursor::new(bytes);
    let pak = PakBuilder::new().key(test_key()).reader(&mut reader).unwrap();
    assert_eq!(pak.version(), Version::V5);
    assert_eq!(pak.mount_point(), "../../../RepakTests/");
    assert!(pak.encrypted_index());
    assert_eq!(pak.files(), ["known-answer.txt"]);
    assert!(pak.get_file_entry("known-answer.txt").unwrap().is_encrypted());
    assert_eq!(
        pak.get("known-answer.txt", &mut reader).unwrap(),
        b"rivals-pack-test"
    );
}

#[test]
fn rewrites_rivals_v11_encrypted_pak_with_mixed_compression() {
    let version = Version::V11;
    let seed = Some(0x205C5A7D);
    let mut writer = PakBuilder::new()
        .key(test_key())
        .compression([repak::Compression::Zlib])
        .writer(Cursor::new(Vec::new()), version, MOUNT_POINT.into(), seed);

    for (path, expected) in fixture_files() {
        writer.write_file(path, path == "zeros.bin", expected).unwrap();
    }
    let bytes = writer.write_index().unwrap().into_inner();
    let mut reader = Cursor::new(&bytes);
    let original = PakBuilder::new().key(test_key()).reader(&mut reader).unwrap();
    assert_fixture_contents(&original, &mut reader, version);

    let mut reader = Cursor::new(rewrite_index(original, &bytes));
    let pak = PakBuilder::new().key(test_key()).reader(&mut reader).unwrap();
    assert!(pak.encrypted_index());
    assert_eq!(pak.path_hash_seed(), seed);
    for (path, _) in FILES {
        let entry = pak.get_file_entry(path).unwrap();
        assert!(entry.is_encrypted(), "{path} was not encrypted");
        assert_eq!(entry.compression_slot.is_some(), path == "zeros.bin");
    }
    assert_fixture_contents(&pak, &mut reader, version);
}

// The UnrealPak-generated fixtures cover the standard plaintext archive
// layout. The encrypted tests above exercise the Rivals cipher convention.
macro_rules! legacy_tests {
    ($name:literal, $test:ident, $suffixes:tt) => {
        legacy_tests!(@version $name, $test, "v5", Version::V5, $suffixes);
        legacy_tests!(@version $name, $test, "v7", Version::V7, $suffixes);
        legacy_tests!(@version $name, $test, "v8a", Version::V8A, $suffixes);
        legacy_tests!(@version $name, $test, "v8b", Version::V8B, $suffixes);
        legacy_tests!(@version $name, $test, "v9", Version::V9, $suffixes);
        legacy_tests!(@version $name, $test, "v11", Version::V11, $suffixes);
    };
    (@version $name:literal, $test:ident, $version:literal, $expected:expr, ($($suffix:literal),+)) => {
        $(
            paste! {
                #[test]
                fn [<test_ $name _version_ $version $suffix>]() {
                    $test($expected, include_bytes!(concat!("packs/pack_", $version, $suffix, ".pak")));
                }
            }
        )+
    };
}

legacy_tests!("read", test_read, ("", "_compress"));
legacy_tests!("write", test_write, (""));
legacy_tests!("rewrite_index", test_rewrite_index, ("", "_compress"));
