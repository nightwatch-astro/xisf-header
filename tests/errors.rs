// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Integration tests for error paths on the public parse and file APIs.

mod common;

use common::wrap_container;
use xisf_header::{Error, Header, StructuralHints};

#[test]
fn parse_rejects_a_changed_signature_byte() {
    let mut bytes = wrap_container("<xisf/>");
    assert!(Header::parse(&bytes).is_ok());
    bytes[0] = b'Z';
    assert!(matches!(
        Header::parse(&bytes),
        Err(Error::InvalidSignature)
    ));
}

#[test]
fn read_from_missing_file_is_an_io_error() {
    let path = std::env::temp_dir().join("xisf-header-does-not-exist.xisf");
    assert!(matches!(Header::read_from_file(&path), Err(Error::Io(_))));
}

#[test]
fn read_from_file_with_bad_signature_errors() {
    let path = std::env::temp_dir().join(format!("xisf-header-badsig-{}.xisf", std::process::id()));
    std::fs::write(&path, b"NOTXISF0................").unwrap();
    assert!(matches!(
        Header::read_from_file(&path),
        Err(Error::InvalidSignature)
    ));
    std::fs::remove_file(&path).ok();
}

#[test]
fn update_file_propagates_parse_errors_without_writing() {
    let path =
        std::env::temp_dir().join(format!("xisf-header-badupdate-{}.xisf", std::process::id()));
    std::fs::write(&path, b"garbage that is not xisf").unwrap();
    let result = Header::update_file(&path, |h| {
        h.set("OBJECT", "M31")?;
        Ok(())
    });
    assert!(result.is_err());
    // The malformed file is left untouched.
    assert_eq!(std::fs::read(&path).unwrap(), b"garbage that is not xisf");
    std::fs::remove_file(&path).ok();
}

#[test]
fn update_file_propagates_edit_closure_errors_without_writing() {
    let path = std::env::temp_dir().join(format!(
        "xisf-header-badupdate-closure-{}.xisf",
        std::process::id()
    ));
    let hints = StructuralHints::default();
    let mut header = Header::new();
    header.set("IMAGETYP", "Master Dark").unwrap();
    std::fs::write(&path, header.to_header_bytes(&hints)).unwrap();
    let original = std::fs::read(&path).unwrap();

    let result = Header::update_file(&path, |_h| {
        Err(Error::InvalidName {
            name: "x".to_owned(),
            reason: "boom",
        })
    });
    assert!(matches!(result, Err(Error::InvalidName { .. })));
    assert_eq!(std::fs::read(&path).unwrap(), original);
    std::fs::remove_file(&path).ok();
}
