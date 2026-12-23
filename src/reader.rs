// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Parsing: preamble validation and XML extraction into a [`Header`].

use std::fs::File;
use std::io::Read;
use std::path::Path;

use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

use crate::error::{Error, Result};
use crate::geometry::GeometryError;
use crate::header::Header;
use crate::keyword::{is_commentary, FitsKeyword};
use crate::property::Property;
use crate::value::Value;

/// The 8-byte XISF monolithic-file signature.
pub(crate) const SIGNATURE: &[u8; 8] = b"XISF0100";

/// Upper bound on the declared XML-header length (8 MiB). Every reader in
/// this crate rejects a larger declared length with [`Error::HeaderTooLarge`]
/// before allocating for it.
pub const MAX_HEADER_LEN: usize = 8 * 1024 * 1024;

impl Header {
    /// Parse an XISF header from raw container bytes.
    ///
    /// Validates the 16-byte preamble — bytes 0–7 are the `XISF0100`
    /// signature, bytes 8–11 are the little-endian XML-header length (capped at
    /// 8 MiB), bytes 12–15 are reserved and ignored — then decodes the UTF-8 XML
    /// header and extracts every `<FITSKeyword>` and `<Property>`. Pixel/
    /// attachment data beyond the header is never read.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TooSmall`] if the input is truncated,
    /// [`Error::InvalidSignature`] on a bad signature, [`Error::HeaderTooLarge`]
    /// if the declared header exceeds the cap, or an XML/UTF-8 error if the
    /// header itself is malformed.
    ///
    /// ```
    /// use xisf_header::{Header, StructuralHints};
    ///
    /// let mut header = Header::new();
    /// header.set("IMAGETYP", "Master Dark")?;
    ///
    /// let bytes = header.to_header_bytes(&StructuralHints::default());
    /// let parsed = Header::parse(&bytes)?;
    /// assert_eq!(parsed.get_str("IMAGETYP")?, Some("Master Dark"));
    /// # Ok::<(), xisf_header::Error>(())
    /// ```
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let (start, end) = split_preamble(bytes)?;
        let xml = std::str::from_utf8(&bytes[start..end])?;
        parse_xml(xml)
    }

    /// Read and parse an XISF header from `reader`, consuming exactly the
    /// 16-byte preamble and the declared XML header and nothing after them, so
    /// the reader is left at the start of the attachment tail.
    ///
    /// Returns the header and the XML length declared in the preamble (the
    /// attachment tail starts at byte `16 + xml_len`). The 8 MiB
    /// [`MAX_HEADER_LEN`] cap is checked before any allocation.
    ///
    /// # Errors
    ///
    /// [`Error::TooSmall`] if the stream ends inside the preamble or XML,
    /// [`Error::InvalidSignature`], [`Error::HeaderTooLarge`], an I/O error
    /// from `reader`, or an XML/UTF-8 error.
    ///
    /// ```
    /// use xisf_header::{Header, StructuralHints};
    ///
    /// let mut header = Header::new();
    /// header.set("IMAGETYP", "Master Dark")?;
    /// let bytes = header.to_header_bytes(&StructuralHints::default());
    ///
    /// let (parsed, xml_len) = Header::read_from(&bytes[..])?;
    /// assert_eq!(parsed.get_str("IMAGETYP")?, Some("Master Dark"));
    /// assert_eq!(16 + xml_len, bytes.len());
    /// # Ok::<(), xisf_header::Error>(())
    /// ```
    pub fn read_from<R: Read>(mut reader: R) -> Result<(Self, usize)> {
        let (_, xml) = read_head(&mut reader)?;
        let header = parse_xml(std::str::from_utf8(&xml)?)?;
        Ok((header, xml.len()))
    }

    /// Read and parse the header of an XISF file, reading only the preamble and
    /// XML header — never the pixel/attachment payload.
    ///
    /// # Errors
    ///
    /// Propagates I/O errors and any [`Header::parse`] error.
    ///
    /// ```
    /// use xisf_header::{Header, StructuralHints};
    ///
    /// let path = std::env::temp_dir().join("xisf-header-doctest-read.xisf");
    /// let mut header = Header::new();
    /// header.set("IMAGETYP", "Master Dark")?;
    /// std::fs::write(&path, header.to_header_bytes(&StructuralHints::default()))?;
    ///
    /// let reloaded = Header::read_from_file(&path)?;
    /// assert_eq!(reloaded.get_str("IMAGETYP")?, Some("Master Dark"));
    /// # std::fs::remove_file(&path).ok();
    /// # Ok::<(), xisf_header::Error>(())
    /// ```
    pub fn read_from_file<P: AsRef<Path>>(path: P) -> Result<Self> {
        let mut file = File::open(path)?;

        let mut preamble = [0u8; 16];
        file.read_exact(&mut preamble)?;
        if &preamble[0..8] != SIGNATURE {
            return Err(Error::InvalidSignature);
        }
        let xml_len =
            u32::from_le_bytes([preamble[8], preamble[9], preamble[10], preamble[11]]) as usize;
        if xml_len > MAX_HEADER_LEN {
            return Err(Error::HeaderTooLarge {
                len: xml_len,
                max: MAX_HEADER_LEN,
            });
        }

        let mut buf = vec![0u8; 16 + xml_len];
        buf[..16].copy_from_slice(&preamble);
        file.read_exact(&mut buf[16..])?;
        Self::parse(&buf)
    }
}

/// Validate the 16-byte preamble and return the byte range `(start, end)` of
/// the UTF-8 XML header within `bytes` (`start` is always 16).
pub(crate) fn split_preamble(bytes: &[u8]) -> Result<(usize, usize)> {
    let Some(preamble) = bytes.first_chunk::<16>() else {
        return Err(Error::TooSmall {
            needed: 16,
            got: bytes.len(),
        });
    };
    let end = 16 + xml_len_from_preamble(preamble)?;
    if bytes.len() < end {
        return Err(Error::TooSmall {
            needed: end,
            got: bytes.len(),
        });
    }
    Ok((16, end))
}

/// Validate a 16-byte preamble (signature and length cap; bytes 12-15 are
/// reserved and ignored) and return the declared XML length. The single home
/// of these rules for the slice and reader entry points.
fn xml_len_from_preamble(preamble: &[u8; 16]) -> Result<usize> {
    if &preamble[0..8] != SIGNATURE {
        return Err(Error::InvalidSignature);
    }
    let xml_len =
        u32::from_le_bytes([preamble[8], preamble[9], preamble[10], preamble[11]]) as usize;
    if xml_len > MAX_HEADER_LEN {
        return Err(Error::HeaderTooLarge {
            len: xml_len,
            max: MAX_HEADER_LEN,
        });
    }
    Ok(xml_len)
}

/// Read the preamble and exactly the declared XML bytes from `reader`,
/// leaving it at the start of the attachment tail. Allocates at most
/// [`MAX_HEADER_LEN`] bytes, and only after the declared length is validated.
pub(crate) fn read_head<R: Read>(reader: &mut R) -> Result<([u8; 16], Vec<u8>)> {
    let mut preamble = [0u8; 16];
    let got = read_up_to(reader, &mut preamble)?;
    if got < 16 {
        return Err(Error::TooSmall { needed: 16, got });
    }
    let xml_len = xml_len_from_preamble(&preamble)?;
    let mut xml = Vec::new();
    reader.take(xml_len as u64).read_to_end(&mut xml)?;
    if xml.len() < xml_len {
        return Err(Error::TooSmall {
            needed: 16 + xml_len,
            got: 16 + xml.len(),
        });
    }
    Ok((preamble, xml))
}

/// Fill `buf` as far as the stream allows and return the byte count.
fn read_up_to<R: Read>(reader: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

/// A `<Property>` opened as a start tag, which may carry its value as child
/// text (the XISF long form for `String` properties) instead of a `value`
/// attribute.
struct OpenProperty {
    id: Option<String>,
    prop: Property,
    has_value_attr: bool,
    /// Byte offset (into the XML `&str`) where the opening `<Property` tag
    /// began, so [`XmlIndex::property_spans`] can record the whole element.
    span_start: usize,
}

/// Byte spans of the modeled elements in a parsed XML header, plus the
/// attachment locations needed for byte-exact updates. Spans are byte offsets
/// into the XML `&str` passed to [`parse_xml_with_index`].
pub(crate) struct XmlIndex {
    /// Span of each named `<FITSKeyword>` element, in document order —
    /// aligned 1:1 with [`Header::keywords`] by index, since both are built
    /// by the same skip-if-nameless traversal.
    pub keyword_spans: Vec<(usize, usize)>,
    /// Span of each id'd `<Property>` element, in document order, paired
    /// with its id (nameless `<Property>`s are skipped, like keywords).
    pub property_spans: Vec<(String, usize, usize)>,
    /// The image insertion point and every attachment location, or an error
    /// reason when the image layout cannot be safely targeted.
    pub image: std::result::Result<ImageInfo, String>,
}

/// One attachment-located element's data block.
#[derive(Clone, Copy)]
pub(crate) struct AttachmentInfo {
    /// Span of the `attachment:OFFSET:SIZE` text (excluding quotes) in XML.
    pub location_span: (usize, usize),
    pub offset: usize,
    pub size: usize,
}

/// Where the single `<Image>` element's children can receive appended
/// keywords/properties, and all attachment locations in the document.
pub(crate) struct ImageInfo {
    pub attachments: Vec<AttachmentInfo>,
    /// Byte offset just before `</Image>`, where new `<FITSKeyword>`/
    /// `<Property>` elements are appended. `None` when `<Image>` is
    /// self-closing and so has no child content to insert into.
    pub insertion_point: Option<usize>,
}

/// Extract keywords and properties from the decoded XML header, and
/// [`XmlIndex`] and [`Header`] together.
fn parse_xml(xml: &str) -> Result<Header> {
    parse_xml_with_index(xml).map(|(header, _)| header)
}

/// Like [`parse_xml`], but also records the byte spans needed to splice a
/// byte-exact update (see [`crate::splice`]).
pub(crate) fn parse_xml_with_index(xml: &str) -> Result<(Header, XmlIndex)> {
    let mut reader = Reader::from_str(xml);
    let mut builder = IndexBuilder::default();

    loop {
        let start = reader.buffer_position() as usize;
        let event = reader.read_event()?;
        let end = reader.buffer_position() as usize;
        match event {
            Event::Empty(e) => builder.empty_element(xml, &e, start, end)?,
            Event::Start(e) => builder.start_element(xml, &e, start, end)?,
            Event::Text(t) => {
                if let Some(value) = builder.property_text_target() {
                    value.push_str(&t.xml_content(XmlVersion::Implicit1_0));
                }
            }
            Event::CData(c) => {
                if let Some(value) = builder.property_text_target() {
                    value.push_str(&c);
                }
            }
            Event::End(e) => builder.end_element(e.local_name().as_ref(), start, end),
            Event::Eof => break,
            _ => {}
        }
    }

    Ok(builder.finish())
}

/// State accumulated while walking the header XML in [`parse_xml_with_index`].
#[derive(Default)]
struct IndexBuilder {
    header: Header,
    open_property: Option<OpenProperty>,
    keyword_spans: Vec<(usize, usize)>,
    property_spans: Vec<(String, usize, usize)>,
    image_count: usize,
    image_end_start: Option<usize>,
    locations: Vec<(bool, AttachmentInfo)>,
}

impl IndexBuilder {
    /// Work shared by empty and start tags: count `<Image>`, record attachment
    /// locations and collect `<FITSKeyword>`s. Returns whether the element is a
    /// `<Property>`, which the caller then reads.
    fn observe_open_tag(
        &mut self,
        xml: &str,
        e: &BytesStart,
        start: usize,
        end: usize,
    ) -> Result<bool> {
        let local = e.local_name();
        let tag = local.as_ref();
        if tag.eq_ignore_ascii_case("Image") {
            self.image_count += 1;
            self.header
                .geometry
                .observe_image(|| image_geometry_attr(e));
        }
        if tag.eq_ignore_ascii_case("FITSKeyword") {
            if let Some(kw) = parse_keyword(e)? {
                self.header.keywords.push(kw);
                self.keyword_spans.push((start, end));
            }
            return Ok(false);
        }
        record_location(xml, start, end, tag, &mut self.locations);
        Ok(tag.eq_ignore_ascii_case("Property"))
    }

    fn empty_element(&mut self, xml: &str, e: &BytesStart, start: usize, end: usize) -> Result<()> {
        if self.observe_open_tag(xml, e, start, end)? {
            let (id, prop, _) = parse_property(e)?;
            if let Some(id) = id {
                self.property_spans.push((id.clone(), start, end));
                self.header.properties.insert(id, prop);
            }
        }
        Ok(())
    }

    fn start_element(&mut self, xml: &str, e: &BytesStart, start: usize, end: usize) -> Result<()> {
        if self.observe_open_tag(xml, e, start, end)? {
            let (id, prop, has_value_attr) = parse_property(e)?;
            self.open_property = Some(OpenProperty {
                id,
                prop,
                has_value_attr,
                span_start: start,
            });
        }
        Ok(())
    }

    /// Where child text (or CDATA) goes: the value of an open `<Property>` that has no `value`
    /// attribute. `None` elsewhere, so callers decode text only when it is kept.
    fn property_text_target(&mut self) -> Option<&mut String> {
        let open = self.open_property.as_mut()?;
        (!open.has_value_attr).then_some(&mut open.prop.value)
    }

    fn end_element(&mut self, tag: &str, start: usize, end: usize) {
        if tag.eq_ignore_ascii_case("Property") {
            if let Some(open) = self.open_property.take() {
                if let Some(id) = open.id {
                    self.property_spans.push((id.clone(), open.span_start, end));
                    self.header.properties.insert(id, open.prop);
                }
            }
        } else if tag.eq_ignore_ascii_case("Image") {
            self.image_end_start = Some(start);
        }
    }

    fn finish(self) -> (Header, XmlIndex) {
        let image = resolve_image(self.image_count, self.locations, self.image_end_start);
        (
            self.header,
            XmlIndex {
                keyword_spans: self.keyword_spans,
                property_spans: self.property_spans,
                image,
            },
        )
    }
}

/// Record attachment locations on non-FITSKeyword elements. FITSKeyword
/// attributes may contain arbitrary text resembling `location=`.
fn record_location(
    xml: &str,
    start: usize,
    end: usize,
    tag: &str,
    locations: &mut Vec<(bool, AttachmentInfo)>,
) {
    let Some((value_start, value_end)) =
        find_attr_value_span(&xml.as_bytes()[start..end], b"location")
    else {
        return;
    };
    let (abs_start, abs_end) = (start + value_start, start + value_end);
    let Some(raw) = xml.get(abs_start..abs_end) else {
        return;
    };
    let Some((offset, size)) = parse_attachment_location(raw) else {
        if raw.starts_with("attachment:") {
            locations.push((
                tag.eq_ignore_ascii_case("Image"),
                AttachmentInfo {
                    location_span: (abs_start, abs_end),
                    offset: usize::MAX,
                    size: 0,
                },
            ));
        }
        return;
    };
    locations.push((
        tag.eq_ignore_ascii_case("Image"),
        AttachmentInfo {
            location_span: (abs_start, abs_end),
            offset,
            size,
        },
    ));
}

/// Resolve the single image and retain every attachment-located element.
fn resolve_image(
    image_count: usize,
    locations: Vec<(bool, AttachmentInfo)>,
    insertion_point: Option<usize>,
) -> std::result::Result<ImageInfo, String> {
    if image_count != 1 {
        return Err(if image_count == 0 {
            "no <Image> element found".to_owned()
        } else {
            format!("found {image_count} <Image> elements; update_file supports exactly one")
        });
    }
    if !locations.iter().any(|(is_image, _)| *is_image) {
        return Err("the <Image> element has no attachment location".to_owned());
    }
    if locations.iter().any(|(_, info)| info.offset == usize::MAX) {
        return Err("malformed attachment location".to_owned());
    }
    Ok(ImageInfo {
        attachments: locations.into_iter().map(|(_, info)| info).collect(),
        insertion_point,
    })
}

/// Parse an `attachment:OFFSET:SIZE` location value.
fn parse_attachment_location(value: &str) -> Option<(usize, usize)> {
    let rest = value.strip_prefix("attachment:")?;
    let (offset, size) = rest.split_once(':')?;
    Some((offset.parse().ok()?, size.parse().ok()?))
}

/// Find the byte span of `attr_name`'s value (excluding quotes) within a
/// single start-tag's raw bytes, case-insensitive on the name. XISF
/// attribute values never contain markup, so a plain scan (rather than a
/// full attribute tokenizer) is sufficient.
fn find_attr_value_span(tag: &[u8], attr_name: &[u8]) -> Option<(usize, usize)> {
    let mut i = 0;
    while i + attr_name.len() <= tag.len() {
        if !tag[i..i + attr_name.len()].eq_ignore_ascii_case(attr_name) {
            i += 1;
            continue;
        }
        let before_ok = i == 0 || tag[i - 1].is_ascii_whitespace();
        if before_ok {
            if let Some(span) = quoted_value_after_name(tag, i + attr_name.len()) {
                return Some(span);
            }
        }
        i += attr_name.len();
    }
    None
}

/// The span of a quoted value (excluding quotes) in `tag`, where `name_end`
/// is just past the attribute name: `ws* = ws* ("…" | '…')`.
fn quoted_value_after_name(tag: &[u8], name_end: usize) -> Option<(usize, usize)> {
    let eq = skip_ascii_whitespace(tag, name_end);
    if tag.get(eq) != Some(&b'=') {
        return None;
    }
    let quote_at = skip_ascii_whitespace(tag, eq + 1);
    let quote = *tag.get(quote_at).filter(|&&b| b == b'"' || b == b'\'')?;
    let value_start = quote_at + 1;
    let rel_end = tag[value_start..].iter().position(|&b| b == quote)?;
    Some((value_start, value_start + rel_end))
}

/// The index of the first non-whitespace byte of `tag` at or after `from`.
fn skip_ascii_whitespace(tag: &[u8], from: usize) -> usize {
    tag[from.min(tag.len())..]
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map_or(tag.len(), |n| from.min(tag.len()) + n)
}

/// Read a `<FITSKeyword name= value= comment=>` element. An element without a
/// `name` attribute yields `None`: a nameless keyword cannot be addressed and
/// is skipped, like a `<Property>` without an `id`.
///
/// `HISTORY`/`COMMENT` are FITS commentary keywords with no value — their
/// free text is read from `comment` (the correct, spec-conformant XISF form:
/// `value="" comment="text"`). If `comment` is empty, fall back to `value`
/// (unquoted) so files this crate wrote before this fix — which quoted the
/// text into `value` — still read their text back; see [`is_commentary`].
fn parse_keyword(e: &BytesStart) -> Result<Option<FitsKeyword>> {
    let mut name = String::new();
    let mut raw_value = String::new();
    let mut comment = String::new();
    for attr in e.attributes() {
        let attr = attr?;
        let value = attr.normalized_value(XmlVersion::Implicit1_0)?;
        match attr.key.as_ref() {
            k if k.eq_ignore_ascii_case("name") => name = value.into_owned(),
            k if k.eq_ignore_ascii_case("value") => raw_value = value.into_owned(),
            k if k.eq_ignore_ascii_case("comment") => comment = value.into_owned(),
            _ => {}
        }
    }
    if name.is_empty() {
        return Ok(None);
    }
    let (value, comment) = if is_commentary(&name) {
        if comment.is_empty() {
            (classify_value(&raw_value), String::new())
        } else {
            (Value::Str(comment), String::new())
        }
    } else {
        (classify_value(&raw_value), comment)
    };
    Ok(Some(FitsKeyword {
        name,
        value,
        comment,
    }))
}

/// Read an `<Image>` element's `geometry` attribute value (attribute name
/// case-insensitive). Every attribute is checked, so a duplicated or
/// otherwise malformed attribute anywhere on the element yields
/// [`GeometryError::Malformed`]. That error stays inside the geometry: the
/// header's keywords and properties still parse.
fn image_geometry_attr(e: &BytesStart) -> std::result::Result<Option<String>, GeometryError> {
    let mut geometry = None;
    for attr in e.attributes() {
        let attr = attr.map_err(|_| GeometryError::Malformed)?;
        if attr.key.as_ref().eq_ignore_ascii_case("geometry") {
            if geometry.is_some() {
                // Same name in different case: quick_xml's duplicate check
                // is case-sensitive.
                return Err(GeometryError::Malformed);
            }
            let value = attr
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(|_| GeometryError::Malformed)?;
            geometry = Some(value.into_owned());
        }
    }
    Ok(geometry)
}

/// Read a `<Property>` element's attributes: `id`, `type`, `value`,
/// `comment`, and `format`, all kept verbatim (XISF property values are not
/// FITS-quoted). Returns the id (if any), the property, and whether a `value`
/// attribute was present (when absent, the value may follow as child text).
fn parse_property(e: &BytesStart) -> Result<(Option<String>, Property, bool)> {
    let mut id = None;
    let mut prop = Property::default();
    let mut has_value_attr = false;
    for attr in e.attributes() {
        let attr = attr?;
        let raw = attr.normalized_value(XmlVersion::Implicit1_0)?;
        match attr.key.as_ref() {
            k if k.eq_ignore_ascii_case("id") => id = Some(raw.into_owned()),
            k if k.eq_ignore_ascii_case("type") => prop.type_ = raw.into_owned(),
            k if k.eq_ignore_ascii_case("value") => {
                prop.value = raw.into_owned();
                has_value_attr = true;
            }
            k if k.eq_ignore_ascii_case("comment") => prop.comment = raw.into_owned(),
            k if k.eq_ignore_ascii_case("format") => prop.format = raw.into_owned(),
            _ => {}
        }
    }
    Ok((id, prop, has_value_attr))
}

/// Classify a keyword value attribute: single-quote-wrapped text is a string
/// value (one quote layer stripped); anything else is a bare literal.
fn classify_value(text: &str) -> Value {
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\'' {
        Value::Str(text[1..text.len() - 1].to_owned())
    } else {
        Value::Literal(text.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Wrap XML in a valid preamble, with explicit reserved bytes.
    fn container(xml: &str, reserved: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(SIGNATURE);
        out.extend_from_slice(&(u32::try_from(xml.len()).unwrap()).to_le_bytes());
        out.extend_from_slice(&reserved);
        out.extend_from_slice(xml.as_bytes());
        out
    }

    #[test]
    fn classify_quoted_and_bare() {
        assert_eq!(classify_value("'M31'"), Value::Str("M31".to_owned()));
        assert_eq!(classify_value("''"), Value::Str(String::new()));
        // One quote layer is stripped, inner quotes stay.
        assert_eq!(classify_value("'''"), Value::Str("'".to_owned()));
        assert_eq!(classify_value("300"), Value::Literal("300".to_owned()));
        assert_eq!(classify_value("'"), Value::Literal("'".to_owned()));
        assert_eq!(classify_value(""), Value::Literal(String::new()));
    }

    #[test]
    fn too_small_preamble() {
        assert!(matches!(
            Header::parse(b"XISF01"),
            Err(Error::TooSmall { needed: 16, got: 6 })
        ));
    }

    #[test]
    fn too_small_for_declared_length() {
        let mut bytes = container("<xisf/>", [0; 4]);
        bytes[8..12].copy_from_slice(&100_u32.to_le_bytes()); // declare more than present
        assert!(matches!(
            Header::parse(&bytes),
            Err(Error::TooSmall { needed: 116, .. })
        ));
    }

    #[test]
    fn header_too_large_is_rejected() {
        let mut bytes = container("<xisf/>", [0; 4]);
        let over = u32::try_from(MAX_HEADER_LEN + 1).unwrap();
        bytes[8..12].copy_from_slice(&over.to_le_bytes());
        assert!(matches!(
            Header::parse(&bytes),
            Err(Error::HeaderTooLarge { max, .. }) if max == MAX_HEADER_LEN
        ));
    }

    #[test]
    fn invalid_utf8_is_rejected() {
        let mut bytes = container("<xisf></xisf>", [0; 4]);
        bytes[20] = 0xFF;
        assert!(matches!(Header::parse(&bytes), Err(Error::Utf8(_))));
    }

    #[test]
    fn malformed_xml_is_rejected() {
        let bytes = container("<xisf><Image></xisf>", [0; 4]);
        assert!(matches!(Header::parse(&bytes), Err(Error::Xml(_))));
    }

    #[test]
    fn reserved_bytes_are_ignored() {
        let bytes = container("<xisf/>", [0xDE, 0xAD, 0xBE, 0xEF]);
        assert!(Header::parse(&bytes).is_ok());
    }

    #[test]
    fn attribute_names_are_case_insensitive() {
        let xml = r#"<xisf><FITSKeyword NAME="GAIN" VALUE="100" COMMENT="c"/></xisf>"#;
        let h = Header::parse(&container(xml, [0; 4])).unwrap();
        assert_eq!(h.get_i64("GAIN").unwrap(), Some(100));
        assert_eq!(h.keywords()[0].comment, "c");
    }

    #[test]
    fn nameless_keywords_are_skipped() {
        let xml = r#"<xisf>
            <FITSKeyword value="'orphan'" comment="no name"/>
            <FITSKeyword name="GAIN" value="100" comment=""/>
        </xisf>"#;
        let h = Header::parse(&container(xml, [0; 4])).unwrap();
        assert_eq!(h.keywords().len(), 1);
        assert_eq!(h.get_i64("GAIN").unwrap(), Some(100));
    }

    #[test]
    fn commentary_keyword_reads_from_comment_attribute() {
        // The canonical, spec-conformant form: no value, text in `comment`.
        let xml = r#"<xisf><FITSKeyword name="HISTORY" value="" comment="processed in PixInsight"/></xisf>"#;
        let h = Header::parse(&container(xml, [0; 4])).unwrap();
        assert_eq!(
            h.get_str("HISTORY").unwrap(),
            Some("processed in PixInsight")
        );
    }

    #[test]
    fn commentary_keyword_falls_back_to_quoted_value_for_backward_compat() {
        // Files this crate wrote before this fix quoted the text into
        // `value` and left `comment` empty; those must keep reading.
        let xml =
            r#"<xisf><FITSKeyword name="HISTORY" value="&apos;old form&apos;" comment=""/></xisf>"#;
        let h = Header::parse(&container(xml, [0; 4])).unwrap();
        assert_eq!(h.get_str("HISTORY").unwrap(), Some("old form"));
    }

    #[test]
    fn unknown_attributes_and_elements_are_skipped() {
        let xml = r#"<xisf>
            <Metadata><Property id="XISF:CreatorApplication" type="String" value="PixInsight"/></Metadata>
            <Image geometry="256:256:1" sampleFormat="UInt16" colorSpace="Gray" location="attachment:4096:131072">
                <FITSKeyword name="GAIN" value="100" comment="" unknown="x"/>
                <Resolution horizontal="72" vertical="72"/>
            </Image>
        </xisf>"#;
        let h = Header::parse(&container(xml, [0; 4])).unwrap();
        assert_eq!(h.get_i64("GAIN").unwrap(), Some(100));
        // Properties are collected wherever they appear in the header.
        assert_eq!(h.property("XISF:CreatorApplication"), Some("PixInsight"));
    }

    #[test]
    fn index_records_element_spans_and_the_image_insertion_point() {
        let xml = concat!(
            r#"<xisf><Property id="A" type="String" value="x"/>"#,
            r#"<Property id="B" type="String">hello<![CDATA[ world]]></Property>"#,
            r#"<Property id="C" type="String" value="attr">ignored text</Property>"#,
            r#"<Property type="String">nameless</Property>"#,
            r#"<FITSKeyword name="K" value="1" comment=""/>"#,
            r#"<FITSKeyword value="2" comment="nameless"/>"#,
            r#"<Image location="attachment:10:20"><FITSKeyword name="L" value="3" comment=""/></Image></xisf>"#,
        );
        let (header, index) = parse_xml_with_index(xml).unwrap();

        let keyword_slices: Vec<&str> = index
            .keyword_spans
            .iter()
            .map(|&(s, e)| &xml[s..e])
            .collect();
        assert_eq!(
            keyword_slices,
            [
                r#"<FITSKeyword name="K" value="1" comment=""/>"#,
                r#"<FITSKeyword name="L" value="3" comment=""/>"#,
            ]
        );
        assert_eq!(header.keywords().len(), 2);

        let property_slices: Vec<(&str, &str)> = index
            .property_spans
            .iter()
            .map(|(id, s, e)| (id.as_str(), &xml[*s..*e]))
            .collect();
        assert_eq!(
            property_slices,
            [
                ("A", r#"<Property id="A" type="String" value="x"/>"#),
                (
                    "B",
                    r#"<Property id="B" type="String">hello<![CDATA[ world]]></Property>"#
                ),
                (
                    "C",
                    r#"<Property id="C" type="String" value="attr">ignored text</Property>"#
                ),
            ]
        );
        assert_eq!(header.property("A"), Some("x"));
        assert_eq!(header.property("B"), Some("hello world"));
        assert_eq!(header.property("C"), Some("attr"));

        let image = index.image.unwrap();
        assert_eq!(image.attachments.len(), 1);
        let attachment = image.attachments[0];
        let (loc_start, loc_end) = attachment.location_span;
        assert_eq!(&xml[loc_start..loc_end], "attachment:10:20");
        assert_eq!((attachment.offset, attachment.size), (10, 20));
        assert_eq!(image.insertion_point, xml.find("</Image>"));
    }

    #[test]
    fn index_image_layout_errors() {
        let reason = |xml: &str| parse_xml_with_index(xml).unwrap().1.image.err();
        assert_eq!(
            reason("<xisf/>").as_deref(),
            Some("no <Image> element found")
        );
        assert_eq!(
            reason(r#"<xisf><Image location="attachment:1:2"/><Image location="attachment:3:4"/></xisf>"#)
                .as_deref(),
            Some("found 2 <Image> elements; update_file supports exactly one")
        );
        assert_eq!(
            reason(r#"<xisf><Image/><Thumbnail location="attachment:1:2"/></xisf>"#).as_deref(),
            Some("the <Image> element has no attachment location")
        );
        assert_eq!(
            reason(r#"<xisf><Image location="attachment:x:2"/></xisf>"#).as_deref(),
            Some("malformed attachment location")
        );
        // A non-attachment location (e.g. inline data) is not an attachment at all.
        assert_eq!(
            reason(r#"<xisf><Image location="inline:base64"/></xisf>"#).as_deref(),
            Some("the <Image> element has no attachment location")
        );
        // location= text inside a FITSKeyword attribute is not a location.
        assert_eq!(
            reason(r#"<xisf><Image><FITSKeyword name="N" value="" comment='location="attachment:1:2"'/></Image></xisf>"#)
                .as_deref(),
            Some("the <Image> element has no attachment location")
        );
        // A self-closing Image has nowhere to insert children.
        let (_, index) =
            parse_xml_with_index(r#"<xisf><Image location="attachment:1:2"/></xisf>"#).unwrap();
        assert_eq!(index.image.unwrap().insertion_point, None);
    }

    #[test]
    fn attr_value_span_scans_quotes_spacing_and_case() {
        fn span(tag: &str) -> Option<&str> {
            find_attr_value_span(tag.as_bytes(), b"location").map(|(s, e)| &tag[s..e])
        }
        assert_eq!(span(r#"<A location="x"/>"#), Some("x"));
        assert_eq!(span("<A location='y'/>"), Some("y"));
        assert_eq!(span("<A LOCATION = \"z\" />"), Some("z"));
        assert_eq!(span("<A\tlocation\n=\n'w'/>"), Some("w"));
        assert_eq!(span(r#"location="first""#), Some("first"));
        // A longer name or a prefix glued to the name is a different attribute.
        assert_eq!(span(r#"<A xlocation="no" location="yes"/>"#), Some("yes"));
        assert_eq!(span(r#"<A location_x="no" location="yes"/>"#), Some("yes"));
        assert_eq!(span(r#"<A name="a" location="yes"/>"#), Some("yes"));
        // No `=`, no quote, or an unterminated quote means no value.
        assert_eq!(span("<A location/>"), None);
        assert_eq!(span("<A location=bare/>"), None);
        assert_eq!(span(r#"<A location="open/>"#), None);
        assert_eq!(span(r#"<A other="x"/>"#), None);
        assert_eq!(span(""), None);
        assert_eq!(span(r#"<A location="">"#), Some(""));
    }
}
