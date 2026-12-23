// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Bounded reader (`Header::read_from`) and streaming update
//! (`Header::update_stream`, `Header::update_file_streaming`).

mod common;

use std::io::{self, Cursor, Read};

use common::{attachment_data, attachment_location, mk_xisf, wrap_container};
use xisf_header::{Error, Header, MAX_HEADER_LEN};

const KEYWORDS: &str = r#"<FITSKeyword name="OBJECT" value="'M 31'" comment=""/>
<FITSKeyword name="GAIN" value="100" comment=""/>"#;

fn sample(data: &[u8]) -> Vec<u8> {
    mk_xisf(KEYWORDS, "", "", data)
}

fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 251) as u8).collect()
}

fn grow(h: &mut Header) -> xisf_header::Result<()> {
    for i in 0..60 {
        h.set(format!("NEW{i}").as_str(), i as i64)?;
    }
    Ok(())
}

fn shrink(h: &mut Header) -> xisf_header::Result<()> {
    h.remove("GAIN")?;
    h.remove("OBJECT")?;
    Ok(())
}

fn stream(container: &[u8], edit: impl FnOnce(&mut Header) -> xisf_header::Result<()>) -> Vec<u8> {
    let mut out = Vec::new();
    Header::update_stream(Cursor::new(container), &mut out, edit).unwrap();
    out
}

// ----- read_from -----------------------------------------------------------

#[test]
fn max_header_len_is_exported() {
    assert_eq!(MAX_HEADER_LEN, 8 * 1024 * 1024);
}

#[test]
fn read_from_returns_header_and_xml_len_and_stops_at_the_tail() {
    let container = sample(&pattern(1000));
    let mut cursor = Cursor::new(&container);
    let (header, xml_len) = Header::read_from(&mut cursor).unwrap();

    assert_eq!(header.get_str("OBJECT").unwrap(), Some("M 31"));
    assert_eq!(
        xml_len,
        u32::from_le_bytes(container[8..12].try_into().unwrap()) as usize
    );
    assert_eq!(
        cursor.position() as usize,
        16 + xml_len,
        "must not read the attachment"
    );
    assert_eq!(header, Header::parse(&container).unwrap());
}

#[test]
fn read_from_errors_are_specific() {
    let good = sample(&[1, 2, 3]);

    let mut bad_sig = good.clone();
    bad_sig[0] = b'Y';
    assert!(matches!(
        Header::read_from(&bad_sig[..]),
        Err(Error::InvalidSignature)
    ));

    assert!(matches!(
        Header::read_from(&good[..10]),
        Err(Error::TooSmall {
            needed: 16,
            got: 10
        })
    ));

    let xml_len = u32::from_le_bytes(good[8..12].try_into().unwrap()) as usize;
    assert!(matches!(
        Header::read_from(&good[..16 + xml_len - 1]),
        Err(Error::TooSmall { .. })
    ));

    let mut over = good.clone();
    over[8..12].copy_from_slice(&u32::try_from(MAX_HEADER_LEN + 1).unwrap().to_le_bytes());
    assert!(matches!(
        Header::read_from(&over[..]),
        Err(Error::HeaderTooLarge {
            max: MAX_HEADER_LEN,
            ..
        })
    ));
}

// ----- update_stream -------------------------------------------------------

#[test]
fn stream_update_matches_update_file_and_relocates_attachment() {
    let data = pattern(5000);
    let container = sample(&data);
    let (old_offset, old_size) = attachment_location(&container);

    for (label, edit, grows) in [
        (
            "grow",
            grow as fn(&mut Header) -> xisf_header::Result<()>,
            true,
        ),
        ("shrink", shrink, false),
        ("noop", |_h: &mut Header| Ok(()), false),
    ] {
        let streamed = stream(&container, edit);

        let dir =
            std::env::temp_dir().join(format!("xisf-stream-eq-{label}-{}", std::process::id()));
        std::fs::write(&dir, &container).unwrap();
        Header::update_file(&dir, edit).unwrap();
        let in_memory = std::fs::read(&dir).unwrap();
        std::fs::remove_file(&dir).ok();
        assert_eq!(
            streamed, in_memory,
            "{label}: must match update_file byte for byte"
        );

        let (offset, size) = attachment_location(&streamed);
        assert_eq!(size, old_size, "{label}: size unchanged");
        assert_eq!(
            attachment_data(&streamed),
            &data[..],
            "{label}: pixel block intact"
        );
        let xml_len = u32::from_le_bytes(streamed[8..12].try_into().unwrap()) as usize;
        assert_eq!(offset, 16 + xml_len, "{label}: offset points at the block");
        assert_eq!(streamed.len(), offset + size, "{label}: no stray bytes");
        match (label, grows) {
            ("noop", _) => assert_eq!(streamed, container),
            (_, true) => assert!(offset > old_offset),
            (_, false) => assert!(offset < old_offset),
        }
    }
}

#[test]
fn stream_update_preserves_checksum_attribute_and_tail_gap() {
    // Hand-built: checksum attribute on <Image>, a gap byte run after the XML
    // and before the block, and trailing bytes after the block.
    let data = pattern(300);
    let xml = |off: usize| {
        format!(
            "<xisf version=\"1.0\"><Image geometry=\"300:1\" sampleFormat=\"UInt8\" colorSpace=\"Gray\" \
             location=\"attachment:{off:06}:300\" checksum=\"sha-1:0123456789abcdef\">\n{KEYWORDS}\n</Image></xisf>"
        )
    };
    let xml_len = xml(0).len();
    let gap = b"GAP!";
    let mut container = wrap_container(&xml(16 + xml_len + gap.len()));
    container.extend_from_slice(gap);
    container.extend_from_slice(&data);
    container.extend_from_slice(b"TRAILER");

    let out = stream(&container, grow);
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("checksum=\"sha-1:0123456789abcdef\""));
    let (offset, size) = attachment_location(&out);
    assert_eq!(&out[offset..offset + size], &data[..]);
    assert_eq!(&out[offset - 4..offset], gap);
    assert!(out.ends_with(b"TRAILER"));
    let xml_len = u32::from_le_bytes(out[8..12].try_into().unwrap()) as usize;
    assert_eq!(offset, 16 + xml_len + gap.len());
}

#[test]
fn stream_update_rejects_truncated_attachment() {
    let container = sample(&pattern(5000));
    let truncated = &container[..container.len() - 1];
    let mut out = Vec::new();
    let err = Header::update_stream(Cursor::new(truncated), &mut out, grow).unwrap_err();
    assert!(
        matches!(err, Error::Unsupported(ref m) if m.contains("out of bounds")),
        "{err:?}"
    );
}

#[test]
fn stream_update_rejects_size_field_larger_than_data() {
    let mut container = sample(&pattern(100));
    let xml_len = u32::from_le_bytes(container[8..12].try_into().unwrap()) as usize;
    let xml = std::str::from_utf8(&container[16..16 + xml_len])
        .unwrap()
        .to_owned();
    let lie = xml.replace(":100\"", ":101\"");
    assert_ne!(xml, lie);
    container.splice(16..16 + xml_len, lie.bytes());
    let mut out = Vec::new();
    assert!(Header::update_stream(Cursor::new(&container), &mut out, |_| Ok(())).is_err());
}

#[test]
fn stream_update_rejects_attachment_inside_the_xml() {
    let xml = format!(
        "<xisf><Image geometry=\"4:1\" sampleFormat=\"UInt8\" colorSpace=\"Gray\" \
         location=\"attachment:20:4\">{KEYWORDS}</Image></xisf>"
    );
    let mut container = wrap_container(&xml);
    container.extend_from_slice(&[0; 8]);
    let mut out = Vec::new();
    assert!(Header::update_stream(Cursor::new(&container), &mut out, |_| Ok(())).is_err());
}

#[test]
fn stream_update_writes_nothing_when_the_edit_fails() {
    let container = sample(&pattern(64));
    let mut out = Vec::new();
    let err = Header::update_stream(Cursor::new(&container), &mut out, |h| {
        h.set("bad name with spaces?", 1_i64)
    });
    assert!(err.is_err());
    assert!(out.is_empty());
}

// ----- update_file_streaming -----------------------------------------------

#[test]
fn update_file_streaming_replaces_the_file_atomically() {
    let data = pattern(4096);
    let container = sample(&data);
    let dir = std::env::temp_dir().join(format!("xisf-stream-file-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.xisf");

    std::fs::write(&path, &container).unwrap();
    Header::update_file_streaming(&path, grow).unwrap();
    let streamed = std::fs::read(&path).unwrap();
    assert_eq!(streamed, stream(&container, grow));
    assert_eq!(attachment_data(&streamed), &data[..]);

    // A failing update leaves the original untouched and no temp file behind.
    std::fs::write(&path, &container[..container.len() - 1]).unwrap();
    assert!(Header::update_file_streaming(&path, grow).is_err());
    assert_eq!(
        std::fs::read(&path).unwrap(),
        &container[..container.len() - 1]
    );
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        1,
        "temp file leaked"
    );

    std::fs::remove_dir_all(&dir).ok();
}

// ----- failures at the replace step -------------------------------------------

type Edit = Box<dyn FnOnce(&mut Header) -> xisf_header::Result<()>>;
type Update = fn(&std::path::Path, Edit) -> xisf_header::Result<()>;

/// Both file-updating APIs, which share one replace path.
fn file_updates() -> [(&'static str, Update); 2] {
    [
        ("update_file", |p, edit| Header::update_file(p, edit)),
        ("update_file_streaming", |p, edit| {
            Header::update_file_streaming(p, edit)
        }),
    ]
}

/// The sorted names in `dir`.
fn names(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A failure at the replace step, after the temp file is written: `path` becomes a non-empty
/// directory while the edit runs, so the final rename over it fails on every OS. The update
/// errors and leaves no temp file, and the directory holds exactly what it held before.
#[test]
fn failed_rename_leaves_no_temp_file() {
    for (api, update) in file_updates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.xisf");
        let aside = dir.path().join("aside.xisf");
        let container = sample(&pattern(4096));
        std::fs::write(&path, &container).unwrap();

        let (swap_path, swap_aside) = (path.clone(), aside.clone());
        let result = update(
            &path,
            Box::new(move |h| {
                std::fs::rename(&swap_path, &swap_aside).unwrap();
                std::fs::create_dir(&swap_path).unwrap();
                std::fs::write(swap_path.join("keep"), b"keep").unwrap();
                grow(h)
            }),
        );

        assert!(matches!(result, Err(Error::Io(_))), "{api}: {result:?}");
        assert_eq!(std::fs::read(&aside).unwrap(), container, "{api}");
        assert_eq!(names(dir.path()), ["a.xisf", "aside.xisf"], "{api}");
        assert_eq!(names(&path), ["keep"], "{api}");
    }
}

/// Windows: a handle that denies delete sharing blocks the rename at the replace step. The
/// update errors, the target keeps its bytes and the temp file is gone.
#[cfg(windows)]
#[test]
fn blocked_rename_leaves_original_bytes_and_no_temp_file() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;

    for (api, update) in file_updates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.xisf");
        let container = sample(&pattern(4096));
        std::fs::write(&path, &container).unwrap();

        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&path)
            .unwrap();
        let result = update(&path, Box::new(grow));
        drop(held);

        assert!(matches!(result, Err(Error::Io(_))), "{api}: {result:?}");
        assert_eq!(std::fs::read(&path).unwrap(), container, "{api}");
        assert_eq!(
            names(dir.path()),
            ["a.xisf"],
            "{api}: no temp file left behind"
        );
    }
}

/// The setuid and setgid bits of the target survive an update, as the base's write-then-chmod
/// order kept them.
#[cfg(unix)]
#[test]
fn update_keeps_setuid_and_setgid_bits() {
    use std::os::unix::fs::PermissionsExt;

    for (api, update) in file_updates() {
        for mode in [0o2750, 0o4750] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("a.xisf");
            std::fs::write(&path, sample(&pattern(64))).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            let set = std::fs::metadata(&path).unwrap().permissions().mode() & 0o7777;
            if set != mode {
                eprintln!("skipped {mode:o}: the process cannot set it (it became {set:o})");
                continue;
            }

            update(&path, Box::new(grow)).unwrap();

            let after = std::fs::metadata(&path).unwrap().permissions().mode() & 0o7777;
            assert_eq!(after, mode, "{api}: special bits survive the update");
        }
    }
}

// ----- memory bound --------------------------------------------------------

/// Reader that serves `head` and then `remaining` zero bytes without storing
/// them, and fails any single read larger than `cap`.
struct CappedReader {
    head: Cursor<Vec<u8>>,
    remaining: u64,
    cap: usize,
    biggest: usize,
}

impl Read for CappedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.biggest = self.biggest.max(buf.len());
        if buf.len() > self.cap {
            return Err(io::Error::other(format!(
                "read of {} exceeds cap {}",
                buf.len(),
                self.cap
            )));
        }
        let n = self.head.read(buf)?;
        if n > 0 {
            return Ok(n);
        }
        let n = buf
            .len()
            .min(usize::try_from(self.remaining).unwrap_or(usize::MAX));
        buf[..n].fill(0);
        self.remaining -= n as u64;
        Ok(n)
    }
}

struct CountingSink(u64);

impl io::Write for CountingSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        assert!(
            buf.len() <= 1 << 20,
            "write of {} is not bounded",
            buf.len()
        );
        self.0 += buf.len() as u64;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn streaming_never_allocates_the_attachment() {
    const SIZE: u64 = 512 * 1024 * 1024;
    let xml = |off: usize| {
        format!(
            "<xisf><Image geometry=\"1:1\" sampleFormat=\"UInt8\" colorSpace=\"Gray\" \
             location=\"attachment:{off:010}:{SIZE}\">\n{KEYWORDS}\n</Image></xisf>"
        )
    };
    let xml_len = xml(0).len();
    let head = wrap_container(&xml(16 + xml_len));

    let mut reader = CappedReader {
        head: Cursor::new(head.clone()),
        remaining: SIZE,
        cap: 1 << 20,
        biggest: 0,
    };
    let mut sink = CountingSink(0);
    Header::update_stream(&mut reader, &mut sink, grow).unwrap();
    assert_eq!(reader.remaining, 0);
    assert!(reader.biggest <= 1 << 20);
    let new_head_len = sink.0 - SIZE;
    assert!(new_head_len > head.len() as u64, "header grew");

    // read_from alone must stay within the 8 MiB header cap as well.
    let mut reader = CappedReader {
        head: Cursor::new(head),
        remaining: SIZE,
        cap: MAX_HEADER_LEN,
        biggest: 0,
    };
    Header::read_from(&mut reader).unwrap();
    assert_eq!(
        reader.remaining, SIZE,
        "read_from must not touch the attachment"
    );
}
