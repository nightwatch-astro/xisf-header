// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Hot paths: parse a realistic header, serialize it untouched and edited, and apply a keyword batch.

use divan::black_box;
use xisf_header::{Header, StructuralHints};

fn main() {
    divan::main();
}

/// A header like a camera frame: 40 keywords (observation metadata, a `HISTORY` log) and a few
/// typed properties, serialized into a full XISF container preamble + XML.
fn realistic_header_bytes() -> Vec<u8> {
    let mut h = Header::new();
    h.set("SIMPLE", true).unwrap();
    h.set("BITPIX", 16_i64).unwrap();
    h.set("NAXIS", 2_i64).unwrap();
    h.set("NAXIS1", 4144_i64).unwrap();
    h.set("NAXIS2", 2822_i64).unwrap();
    h.set("OBJECT", "M31").unwrap();
    h.set("DATE-OBS", "2026-07-11T22:15:03.250").unwrap();
    h.set("EXPTIME", 120.0).unwrap();
    h.set("GAIN", 120_i64).unwrap();
    h.set("CCD-TEMP", -10.1).unwrap();
    h.set("FILTER", "Ha").unwrap();
    h.set("INSTRUME", "ZWO ASI294MC Pro").unwrap();
    h.set("RA", 10.684_708_3).unwrap();
    h.set("DEC", 41.268_75).unwrap();
    h.set("TELESCOP", "Esprit 100ED").unwrap();
    h.set_comment("EXPTIME", "[s] Total integration time")
        .unwrap();
    for i in 0..25 {
        h.append("HISTORY", format!("calibration step {i}: dark, flat, bias"))
            .unwrap();
    }
    h.set_property_with_type("Instrument:Telescope:FocalLength", "0.53", "Float32")
        .unwrap();
    h.set_property_with_type("Instrument:Sensor:Temperature", "-10.0", "Float32")
        .unwrap();
    h.set_property("Observation:Object:Name", "M31").unwrap();
    h.to_header_bytes(&StructuralHints::default())
}

#[divan::bench]
fn parse(bencher: divan::Bencher) {
    let bytes = realistic_header_bytes();
    bencher.bench(|| Header::parse(black_box(&bytes)).unwrap());
}

#[divan::bench]
fn write(bencher: divan::Bencher) {
    let header = Header::parse(&realistic_header_bytes()).unwrap();
    let hints = StructuralHints::default();
    bencher.bench(|| black_box(&header).to_header_bytes(black_box(&hints)));
}

#[divan::bench]
fn get_typed_values(bencher: divan::Bencher) {
    let header = Header::parse(&realistic_header_bytes()).unwrap();
    bencher.bench(|| {
        let h = black_box(&header);
        (
            h.get_f64("EXPTIME").unwrap(),
            h.get_i64("GAIN").unwrap(),
            h.get_str("OBJECT").unwrap(),
            h.get_datetime("DATE-OBS").unwrap(),
        )
    });
}

#[divan::bench]
fn set_many_batch(bencher: divan::Bencher) {
    let header = Header::parse(&realistic_header_bytes()).unwrap();
    bencher
        .with_inputs(|| header.clone())
        .bench_local_values(|mut h| {
            h.set_many([("EXPTIME", 60.0), ("CCD-TEMP", -15.0), ("RA", 11.0)])
                .unwrap();
            h
        });
}
