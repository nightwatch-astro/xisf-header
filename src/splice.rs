// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Byte-exact, data-preserving `Header::update_file`: splice only the edited
//! `<FITSKeyword>`/`<Property>` elements (and the attachment offset, if the
//! header's length changed) into the original file's raw bytes, leaving
//! every other byte — unmodeled XML, whitespace, the attached data block —
//! untouched.

use std::io::{Read, Write};
use std::path::Path;

use quick_xml::events::{BytesStart, Event};
use quick_xml::Writer;

use crate::error::{Error, Result};
use crate::header::Header;
use crate::keyword::FitsKeyword;
use crate::property::Property;
use crate::reader::{self, AttachmentInfo, ImageInfo};
use crate::value::Value;

/// Buffer size for copying the attachment tail; the only per-file allocation
/// besides the XML header (itself capped at `MAX_HEADER_LEN`).
const COPY_CHUNK: usize = 64 * 1024;

const INFALLIBLE: &str = "writing XML to an in-memory buffer cannot fail";

/// A byte range in the original XML replaced by `bytes` (empty to delete the
/// range, or a zero-width `start == end` to insert without deleting).
struct Region {
    start: usize,
    end: usize,
    bytes: Vec<u8>,
}

/// Read `path`, apply `edit` to its parsed [`Header`], and splice the result
/// back in place. See [`crate::Header::update_file`] for the public contract.
pub(crate) fn update_file<P: AsRef<Path>>(
    path: P,
    edit: impl FnOnce(&mut Header) -> Result<()>,
) -> Result<()> {
    let path = path.as_ref();
    let original = std::fs::read(path)?;
    let (_, xml_end) = reader::split_preamble(&original)?;
    let preamble = original[..16]
        .try_into()
        .expect("split_preamble checked 16 bytes");
    let (mut out, _) = rebuild_head(
        &preamble,
        &original[16..xml_end],
        Some(original.len()),
        edit,
    )?;
    out.extend_from_slice(&original[xml_end..]);
    atomic_write(path, &out)
}

/// Stream an update from `source` to `dest`: only the preamble and XML are
/// buffered; the attachment tail is copied in bounded chunks. See
/// [`crate::Header::update_stream`] for the public contract.
pub(crate) fn update_stream<R: Read, W: Write>(
    mut source: R,
    mut dest: W,
    edit: impl FnOnce(&mut Header) -> Result<()>,
) -> Result<()> {
    let (preamble, xml) = reader::read_head(&mut source)?;
    let xml_end = 16 + xml.len();
    let (head, max_end) = rebuild_head(&preamble, &xml, None, edit)?;
    dest.write_all(&head)?;
    let tail = copy_bounded(&mut source, &mut dest)?;
    // Bounds can only be checked against the real length once it is known.
    if xml_end + tail < max_end {
        return Err(attachment_out_of_bounds());
    }
    dest.flush()?;
    Ok(())
}

/// Streaming counterpart of [`update_file`]: the result is written to a
/// uniquely named temp file beside `path` and renamed over it, so memory stays bounded.
pub(crate) fn update_file_streaming<P: AsRef<Path>>(
    path: P,
    edit: impl FnOnce(&mut Header) -> Result<()>,
) -> Result<()> {
    let target = std::fs::canonicalize(path.as_ref())?;
    let source = std::fs::File::open(&target)?;
    atomic_replace(&target, |out| update_stream(source, out, edit))
}

fn attachment_out_of_bounds() -> Error {
    Error::Unsupported("attachment location/size is out of bounds".to_owned())
}

/// Copy `source` to `dest` through one fixed buffer, returning the byte count.
fn copy_bounded<R: Read, W: Write>(source: &mut R, dest: &mut W) -> Result<usize> {
    let mut buf = vec![0u8; COPY_CHUNK];
    let mut total = 0;
    loop {
        match source.read(&mut buf) {
            Ok(0) => return Ok(total),
            Ok(n) => {
                dest.write_all(&buf[..n])?;
                total += n;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
}

/// Apply `edit` to the header in `xml_raw` and return the new preamble + XML
/// bytes, plus the end offset the original attachments require of the file.
/// `total_len` is the original file length when known, so attachment bounds
/// are checked up front; a streaming caller passes `None` and checks later.
fn rebuild_head(
    preamble: &[u8; 16],
    xml_raw: &[u8],
    total_len: Option<usize>,
    edit: impl FnOnce(&mut Header) -> Result<()>,
) -> Result<(Vec<u8>, usize)> {
    let xml_end = 16 + xml_raw.len();
    let xml_full = std::str::from_utf8(xml_raw)?;

    // quick_xml strips a leading UTF-8 BOM and reports byte positions relative
    // to the post-BOM content, so all recorded spans must index the same
    // post-BOM slice. Strip it here for parsing + splicing, and re-prepend the
    // exact BOM bytes verbatim when writing back (so the on-disk header — and
    // thus the preamble length field and attachment offset — still counts it).
    let bom_len = if xml_full.starts_with('\u{FEFF}') {
        '\u{FEFF}'.len_utf8()
    } else {
        0
    };
    let bom = &xml_raw[..bom_len];
    let xml = &xml_full[bom_len..];

    let (before, index) = reader::parse_xml_with_index(xml)?;
    let reader::XmlIndex {
        keyword_spans,
        property_spans,
        image,
    } = index;
    let image = image.map_err(Error::Unsupported)?;

    let mut after = before.clone();
    edit(&mut after)?;

    let xml_bytes = xml.as_bytes();
    let mut regions = content_regions(&before, &after, &keyword_spans, &property_spans, &image)?;
    regions.sort_by_key(|r| r.start);

    let content_delta: isize = regions
        .iter()
        .map(|r| r.bytes.len() as isize - (r.end - r.start) as isize)
        .sum();
    let max_end = validate_attachment_layout(&image.attachments, xml_end, total_len)?;
    if content_delta != 0 {
        regions.extend(relocate_attachments(content_delta, &image.attachments)?);
        regions.sort_by_key(|r| r.start);
    }

    validate_regions(&regions, xml_bytes.len())?;

    let new_xml = splice(xml_bytes, &regions);
    // The attachment tail (data blocks and any gaps between them) is copied
    // verbatim after the new header, so every offset shifts by the same delta.
    let header_len = bom.len() + new_xml.len();
    let mut head = Vec::with_capacity(16 + header_len);
    head.extend_from_slice(&preamble[0..8]);
    head.extend_from_slice(
        &u32::try_from(header_len)
            .map_err(|_| {
                Error::Unsupported("rewritten XML header exceeds the supported length".to_owned())
            })?
            .to_le_bytes(),
    );
    head.extend_from_slice(&preamble[12..16]);
    head.extend_from_slice(bom);
    head.extend_from_slice(&new_xml);
    Ok((head, max_end))
}

/// Build every region except the (possibly unnecessary) attachment-offset
/// rewrite: edited/removed keyword and property spans, plus one insertion
/// region for anything newly added.
fn content_regions(
    before: &Header,
    after: &Header,
    keyword_spans: &[(usize, usize)],
    property_spans: &[(String, usize, usize)],
    image: &ImageInfo,
) -> Result<Vec<Region>> {
    let mut regions = Vec::new();

    let (kept, new_keywords) = match_keywords(&before.keywords, &after.keywords);
    for (i, &(start, end)) in keyword_spans.iter().enumerate() {
        match kept[i] {
            Some(j) if after.keywords[j] == before.keywords[i] => {} // unchanged: leave verbatim
            Some(j) => regions.push(Region {
                start,
                end,
                bytes: render_keyword(&after.keywords[j]),
            }),
            None => regions.push(Region {
                start,
                end,
                bytes: Vec::new(),
            }), // removed
        }
    }

    for (id, start, end) in property_spans {
        match after.properties.get(id) {
            None => regions.push(Region {
                start: *start,
                end: *end,
                bytes: Vec::new(),
            }),
            Some(p) if before.properties.get(id) == Some(p) => {} // unchanged: leave verbatim
            Some(p) => regions.push(Region {
                start: *start,
                end: *end,
                bytes: render_property(id, p),
            }),
        }
    }
    let existing_ids: std::collections::HashSet<&str> = property_spans
        .iter()
        .map(|(id, _, _)| id.as_str())
        .collect();
    let new_properties: Vec<&String> = after
        .properties
        .keys()
        .filter(|id| !existing_ids.contains(id.as_str()))
        .collect();

    if !new_keywords.is_empty() || !new_properties.is_empty() {
        let insertion_point = image.insertion_point.ok_or_else(|| {
            Error::Unsupported(
                "cannot add keywords or properties: <Image> is self-closing and has no \
                 children to insert into"
                    .to_owned(),
            )
        })?;
        let mut block = Vec::new();
        for kw in &new_keywords {
            block.extend_from_slice(b"\n    ");
            block.extend_from_slice(&render_keyword(kw));
        }
        for id in &new_properties {
            block.extend_from_slice(b"\n    ");
            block.extend_from_slice(&render_property(id, &after.properties[id.as_str()]));
        }
        regions.push(Region {
            start: insertion_point,
            end: insertion_point,
            bytes: block,
        });
    }

    Ok(regions)
}

/// Match each original keyword slot to its surviving position in `after`, by
/// name, preserving relative order; anything left over in `after` is newly
/// appended. Relies on the public `Header` API invariant that edits only
/// update an existing slot in place, delete a slot, or push new slots to the
/// tail — never reorder or insert mid-vector — so a name match, walked
/// left-to-right, is enough to tell "kept" from "removed" from "new".
///
/// With duplicate names (e.g. repeated `HISTORY`), removing one occurrence
/// while editing another in the same `edit` closure can misattribute the
/// edit to the wrong original span: the resulting `Header` value is still
/// correct, but the surviving occurrence may be re-rendered (losing its
/// original byte formatting) instead of a removed one. This is a narrow,
/// documented limitation, not a data-loss risk.
fn match_keywords<'a>(
    before: &[FitsKeyword],
    after: &'a [FitsKeyword],
) -> (Vec<Option<usize>>, Vec<&'a FitsKeyword>) {
    let mut kept = vec![None; before.len()];
    let mut j = 0;
    for (i, kw) in before.iter().enumerate() {
        if j < after.len() && after[j].name == kw.name {
            kept[i] = Some(j);
            j += 1;
        }
    }
    (kept, after[j..].iter().collect())
}

/// Recompute every attachment location using the final XML length delta.
/// Each location's digit-width change contributes to the same delta, so
/// iterate until the rendered locations and resulting offsets agree.
fn relocate_attachments(
    content_delta: isize,
    attachments: &[AttachmentInfo],
) -> Result<Vec<Region>> {
    let mut total_delta = content_delta;
    for _ in 0..16 {
        let regions = attachments
            .iter()
            .map(|attachment| relocate_attachment(total_delta, attachment))
            .collect::<Result<Vec<_>>>()?;
        let locations_delta: isize = regions
            .iter()
            .map(|region| region.bytes.len() as isize - (region.end - region.start) as isize)
            .sum();
        let needed_delta = content_delta + locations_delta;
        if needed_delta == total_delta {
            return Ok(regions);
        }
        total_delta = needed_delta;
    }
    Err(Error::Unsupported(
        "attachment offsets did not converge while recomputing the header length".to_owned(),
    ))
}

/// Render one location at an offset shifted by the final header length delta.
fn relocate_attachment(total_delta: isize, attachment: &AttachmentInfo) -> Result<Region> {
    let offset = attachment
        .offset
        .checked_add_signed(total_delta)
        .ok_or_else(|| {
            Error::Unsupported("edit shifted the attachment offset below zero".to_owned())
        })?;
    Ok(Region {
        start: attachment.location_span.0,
        end: attachment.location_span.1,
        bytes: format!("attachment:{offset}:{}", attachment.size).into_bytes(),
    })
}

/// Reject out-of-range or overlapping splice regions before indexing XML.
fn validate_regions(regions: &[Region], xml_len: usize) -> Result<()> {
    let mut end = 0;
    for region in regions {
        if region.start > region.end || region.end > xml_len || region.start < end {
            return Err(Error::Unsupported(
                "attachment or edited XML spans overlap or exceed the header".to_owned(),
            ));
        }
        end = region.end;
    }
    Ok(())
}

/// Apply non-overlapping `regions` (sorted by `start`) to `xml`, copying
/// everything between and around them verbatim.
fn splice(xml: &[u8], regions: &[Region]) -> Vec<u8> {
    let mut out = Vec::with_capacity(xml.len());
    let mut cursor = 0;
    for r in regions {
        out.extend_from_slice(&xml[cursor..r.start]);
        out.extend_from_slice(&r.bytes);
        cursor = r.end;
    }
    out.extend_from_slice(&xml[cursor..]);
    out
}

fn validate_attachment_layout(
    attachments: &[AttachmentInfo],
    xml_end: usize,
    total_len: Option<usize>,
) -> Result<usize> {
    let mut ranges = Vec::with_capacity(attachments.len());
    for attachment in attachments {
        let end = attachment
            .offset
            .checked_add(attachment.size)
            .filter(|&end| total_len.is_none_or(|len| end <= len))
            .ok_or_else(attachment_out_of_bounds)?;
        if attachment.offset < xml_end {
            return Err(Error::Unsupported(
                "attachment offset overlaps the XML header".to_owned(),
            ));
        }
        ranges.push((attachment.offset, end));
    }
    ranges.sort_unstable_by_key(|&(start, _)| start);
    if ranges.windows(2).any(|pair| pair[1].0 < pair[0].1) {
        return Err(Error::Unsupported(
            "attachment data blocks overlap".to_owned(),
        ));
    }
    Ok(ranges.iter().map(|r| r.1).max().unwrap_or(0))
}

/// Write `bytes` to `path` atomically: see [`atomic_replace`].
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let target = std::fs::canonicalize(path)?;
    atomic_replace(&target, |out| Ok(out.write_all(bytes)?))
}

/// Fill a replacement for `target` through `fill`, then rename it over `target`.
/// `target` must already be canonical, so the temp file lands in the real target's
/// directory (same filesystem, so the rename is atomic) and the rename replaces the target
/// rather than a symlink to it.
///
/// [`tempfile::NamedTempFile`] creates a uniquely named temp file there and deletes it unless
/// the rename succeeds. `fill` writes it, the target's mode is copied on Unix (every bit, so
/// setuid, setgid and sticky survive; best effort, as before), the file is fsynced, and only
/// then is it renamed over the target (on Windows a replacing `MoveFileExW`). Any failure
/// before the rename returns `Err`, leaves the original untouched and leaves no temp file; a
/// failed rename does the same, so a caller never sees `Err` for a file that changed.
///
/// After a successful rename, on Unix, the directory is fsynced so the rename is durable. That
/// sync is best effort and its error is dropped: the replace has already happened, and
/// returning `Err` would wrongly report the file as unchanged. Ownership is not copied.
fn atomic_replace(
    target: &Path,
    fill: impl FnOnce(&mut std::fs::File) -> Result<()>,
) -> Result<()> {
    let dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = target
        .file_name()
        .map_or_else(|| "xisf-header".into(), |n| n.to_string_lossy());

    // Guarded from creation: every `?` below drops `tmp`, which deletes it.
    let mut tmp = tempfile::Builder::new()
        .prefix(&format!(".{name}."))
        .suffix(".tmp")
        .tempfile_in(dir)?;
    fill(tmp.as_file_mut())?;
    copy_mode(target, tmp.as_file());
    tmp.as_file().sync_all()?;
    // On failure, `PersistError` drops its file handle and with it the temp file.
    tmp.persist(target).map_err(|e| e.error)?;
    sync_dir(dir);
    Ok(())
}

/// Copy `src`'s permissions, special bits included, onto the open file `dst`. Best effort, as
/// the splice always did: a failure keeps the temp file's own mode.
#[cfg(unix)]
fn copy_mode(src: &Path, dst: &std::fs::File) {
    if let Ok(meta) = std::fs::metadata(src) {
        let _ = dst.set_permissions(meta.permissions());
    }
}

/// No-op off Unix: the file keeps the mode the temp file was created with.
#[cfg(not(unix))]
fn copy_mode(_src: &Path, _dst: &std::fs::File) {}

/// Best-effort fsync of `dir` after the rename. The error is ignored on purpose: the replace
/// has already happened, so returning `Err` would wrongly report the file as unchanged.
#[cfg(unix)]
fn sync_dir(dir: &Path) {
    if let Ok(dir) = std::fs::File::open(dir) {
        let _ = dir.sync_all();
    }
}

/// No-op off Unix: Windows has no directory fsync.
#[cfg(not(unix))]
fn sync_dir(_dir: &Path) {}

/// Render a single `<FITSKeyword .../>` element. Mirrors
/// [`crate::writer::Header::render_xml`]'s keyword rendering — kept in sync
/// by hand since the splice path re-renders only edited elements.
fn render_keyword(kw: &FitsKeyword) -> Vec<u8> {
    let mut w = Writer::new(Vec::new());
    let mut e = BytesStart::new("FITSKeyword");
    e.push_attribute(("name", kw.name.as_str()));
    if crate::keyword::is_commentary(&kw.name) {
        e.push_attribute(("value", ""));
        e.push_attribute(("comment", kw.value.text()));
    } else {
        let value = match &kw.value {
            Value::Str(s) => format!("'{s}'"),
            Value::Literal(s) => s.clone(),
        };
        e.push_attribute(("value", value.as_str()));
        e.push_attribute(("comment", kw.comment.as_str()));
    }
    w.write_event(Event::Empty(e)).expect(INFALLIBLE);
    w.into_inner()
}

/// Render a single `<Property .../>` element.
fn render_property(id: &str, p: &Property) -> Vec<u8> {
    let mut w = Writer::new(Vec::new());
    let mut e = BytesStart::new("Property");
    e.push_attribute(("id", id));
    e.push_attribute(("type", p.type_.as_str()));
    e.push_attribute(("value", p.value.as_str()));
    if !p.format.is_empty() {
        e.push_attribute(("format", p.format.as_str()));
    }
    if !p.comment.is_empty() {
        e.push_attribute(("comment", p.comment.as_str()));
    }
    w.write_event(Event::Empty(e)).expect(INFALLIBLE);
    w.into_inner()
}
