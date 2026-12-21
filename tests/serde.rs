// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Serde round-trip tests (only built with `--features serde`).
#![cfg(feature = "serde")]

use xisf_header::{Header, Property, StructuralHints};

fn sample() -> Header {
    let mut h = Header::new();
    h.set("IMAGETYP", "Master Dark").unwrap();
    h.set_comment("IMAGETYP", "Type of image").unwrap();
    h.set("EXPTIME", 300.0).unwrap();
    h.set("SIMPLE", true).unwrap();
    h.append("HISTORY", "a").unwrap();
    h.append("HISTORY", "b").unwrap();
    h.set_property_with_type("Instrument:Telescope:FocalLength", "0.135", "Float32")
        .unwrap();
    h
}

#[test]
fn header_round_trips_through_json() {
    let h = sample();
    let json = serde_json::to_string(&h).unwrap();
    let back: Header = serde_json::from_str(&json).unwrap();
    assert_eq!(back, h);

    // The revived header is fully functional.
    assert_eq!(back.get_f64("EXPTIME").unwrap(), Some(300.0));
    assert_eq!(back.count("HISTORY"), 2);
    assert_eq!(
        back.properties()["Instrument:Telescope:FocalLength"].type_,
        "Float32"
    );

    // A header parsed from a container serializes without its native geometry.
    let parsed = Header::parse(&h.to_header_bytes(&StructuralHints::default())).unwrap();
    assert!(parsed.image_geometry().is_some());
    let from_container: Header =
        serde_json::from_str(&serde_json::to_string(&parsed).unwrap()).unwrap();
    assert_eq!(from_container, h);
    assert_eq!(from_container.image_geometry(), None);
}

/// Compile-time guard: both public serde impls exist on `StructuralHints`.
#[test]
fn structural_hints_implements_serialize_and_deserialize_owned() {
    fn assert_serde<T: serde::Serialize + serde::de::DeserializeOwned>() {}
    assert_serde::<StructuralHints>();
}

#[test]
fn property_type_field_serializes_as_type() {
    let p = Property::new("Float32", "0.135");
    let json = serde_json::to_string(&p).unwrap();
    assert!(json.contains(r#""type":"Float32""#), "{json}");
}
