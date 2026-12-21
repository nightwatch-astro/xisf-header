// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Property-based round-trip tests: arbitrary headers must survive
//! serialization and parsing unchanged.

use proptest::prelude::*;
use xisf_header::{Fixed, Header, Literal, StructuralHints};

mod common;
use common::pinned_proptest;

/// Valid keyword names: 1–8 ASCII alphanumerics, `-`, or `_`. Excludes the
/// FITS commentary keywords (`HISTORY`/`COMMENT`): those are always
/// serialized value="" + text-in-comment (see `is_commentary`), which this
/// generic literal/comment fuzz strategy doesn't model — they get dedicated
/// tests instead.
fn keyword_name() -> impl Strategy<Value = String> {
    proptest::string::string_regex("[A-Za-z0-9_-]{1,8}")
        .unwrap()
        .prop_filter("excludes commentary keywords", |n| {
            n != "HISTORY" && n != "COMMENT"
        })
}

/// String values: printable ASCII (attribute-value normalization folds tabs
/// and newlines, so those are out of scope for a round-trip guarantee).
fn string_value() -> impl Strategy<Value = String> {
    proptest::string::string_regex("[ -~]{0,40}").unwrap()
}

/// Bare literals as they occur in practice: integers, floats, logicals.
fn literal_value() -> impl Strategy<Value = String> {
    prop_oneof![
        any::<i64>().prop_map(|n| n.to_string()),
        (-1.0e15..1.0e15_f64).prop_map(|f| format!("{f}")),
        Just("T".to_owned()),
        Just("F".to_owned()),
    ]
}

/// A keyword: name, value (string or literal), comment.
#[derive(Debug, Clone)]
enum Kind {
    Str(String),
    Lit(String),
}

fn keyword() -> impl Strategy<Value = (String, Kind, String)> {
    (
        keyword_name(),
        prop_oneof![
            string_value().prop_map(Kind::Str),
            literal_value().prop_map(Kind::Lit),
        ],
        string_value(),
    )
}

/// Property ids: ASCII alphanumerics, `_`, `:`.
fn property() -> impl Strategy<Value = (String, String, String)> {
    (
        proptest::string::string_regex("[A-Za-z0-9_:]{1,30}").unwrap(),
        string_value(),
        prop_oneof![
            Just("String".to_owned()),
            Just("Float32".to_owned()),
            Just("Int32".to_owned()),
            Just("TimePoint".to_owned()),
        ],
    )
}

fn build_header(
    keywords: &[(String, Kind, String)],
    properties: &[(String, String, String)],
) -> Header {
    let mut h = Header::new();
    for (name, kind, comment) in keywords {
        let occurrence = h.count(name);
        match kind {
            Kind::Str(s) => h.append(name, s.as_str()).unwrap(),
            Kind::Lit(l) => h.append(name, Literal(l.clone())).unwrap(),
        }
        if !comment.is_empty() {
            h.set_comment((name.as_str(), occurrence), comment.clone())
                .unwrap();
        }
    }
    for (id, value, type_) in properties {
        h.set_property_with_type(id, value, type_).unwrap();
    }
    h
}

proptest! {
    // 48 cases keep this property under the 100 ms unit-test budget.
    #![proptest_config(pinned_proptest(48))]

    #[test]
    fn arbitrary_headers_round_trip(
        keywords in proptest::collection::vec(keyword(), 0..16),
        properties in proptest::collection::vec(property(), 0..8),
    ) {
        let h = build_header(&keywords, &properties);
        let hints = StructuralHints::default();

        let header_only = Header::parse(&h.to_header_bytes(&hints)).unwrap();
        prop_assert_eq!(&header_only, &h);
    }
}

/// `Fixed(x, precision)` reads back within half a unit of the last printed digit, plus one float
/// rounding step of `x`.
fn fixed_error_within_bound(x: f64, precision: usize) -> bool {
    let mut h = Header::new();
    h.set("VALUE", Fixed(x, precision)).unwrap();
    let read = h.get_f64("VALUE").unwrap().unwrap();
    let half_unit = 0.5 * 10f64.powi(-i32::try_from(precision).unwrap());
    (read - x).abs() <= half_unit + x.abs() * f64::EPSILON
}

/// Inputs found by search whose error exceeds half a unit by a few float steps (the printed
/// decimal is exact; the subtraction `read - x` rounds). They need the `x.abs() * EPSILON` slack.
#[test]
fn fixed_value_float_rounding_step_cases() {
    for (x, precision) in [(-506_643.218_476_15, 7), (-990_142.405_713_5, 6)] {
        assert!(fixed_error_within_bound(x, precision), "{x} at {precision}");
    }
}

/// Known answers the generator rarely draws: signed zero and the smallest subnormal.
#[test]
fn f64_edge_values_read_back_bit_identical() {
    for x in [
        -0.0_f64,
        0.0,
        f64::from_bits(1),
        f64::MIN_POSITIVE,
        f64::MAX,
        f64::MIN,
    ] {
        let mut h = Header::new();
        h.set("VALUE", x).unwrap();
        let parsed = Header::parse(&h.to_header_bytes(&StructuralHints::default())).unwrap();
        let read = parsed.get_f64("VALUE").unwrap().unwrap();
        assert_eq!(read.to_bits(), x.to_bits(), "{x:e}");
    }
}

proptest! {
    #![proptest_config(pinned_proptest(64))]

    /// Invariant: a finite `f64` written with the default formatting reads back bit-identical
    /// (`-0.0` and `+0.0` differ).
    #[test]
    fn f64_value_reads_back_identically(x in any::<f64>().prop_filter("finite", |x| x.is_finite())) {
        let mut h = Header::new();
        h.set("VALUE", x).unwrap();
        let parsed = Header::parse(&h.to_header_bytes(&StructuralHints::default())).unwrap();
        let read = parsed.get_f64("VALUE").unwrap().unwrap();
        prop_assert_eq!(read.to_bits(), x.to_bits());
    }

    /// Invariant: every `i64` survives write, parse and the lenient integer read unchanged.
    #[test]
    fn i64_value_reads_back_identically(n in any::<i64>()) {
        let mut h = Header::new();
        h.set("VALUE", n).unwrap();
        let parsed = Header::parse(&h.to_header_bytes(&StructuralHints::default())).unwrap();
        prop_assert_eq!(parsed.get_i64("VALUE").unwrap(), Some(n));
    }

    /// Invariant: `Fixed(x, p)` reads back within half a unit of the last printed digit, plus one
    /// float rounding step of `x`.
    #[test]
    fn fixed_value_is_within_rounding_error(x in -1.0e6..1.0e6_f64, precision in 0usize..8) {
        prop_assert!(fixed_error_within_bound(x, precision), "{x} at {precision} digits");
    }

    /// Known answer: a native `W:H:C` geometry attribute reads as dimensions `[W, H]` and `C` channels.
    #[test]
    fn image_geometry_reads_native_attribute(w in 1u32..100_000, h in 1u32..100_000, c in 1u32..8) {
        let xml = format!(r#"<xisf><Image geometry="{w}:{h}:{c}" location="attachment:0:0"/></xisf>"#);
        let header = Header::parse(&common::wrap_container(&xml)).unwrap();
        let geometry = header.image_geometry().unwrap().unwrap();
        prop_assert_eq!(geometry.dimensions(), &[w, h][..]);
        prop_assert_eq!(geometry.channels(), c);
    }
}
