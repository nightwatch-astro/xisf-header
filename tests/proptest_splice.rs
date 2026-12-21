// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Property tests for the byte-exact `update_file` splice over generated containers.

mod common;

use common::{attachment_data, mk_xisf};
use proptest::prelude::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use xisf_header::Header;

static NEXT_FILE: AtomicUsize = AtomicUsize::new(0);

fn scratch_path() -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "xisf-header-prop-splice-{}-{}.xisf",
        std::process::id(),
        NEXT_FILE.fetch_add(1, Ordering::Relaxed)
    ))
}

fn keywords_xml(values: &[String]) -> String {
    values
        .iter()
        .enumerate()
        .map(|(i, v)| format!(r#"<FITSKeyword name="K{i}" value="{v}" comment="c{i}"/>"#))
        .collect::<Vec<_>>()
        .join("\n")
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// Invariant: a no-op `update_file` reproduces the file byte for byte, and a growing edit
    /// leaves the attached data block and every other keyword untouched.
    #[test]
    fn update_file_preserves_data_and_other_keywords(
        values in proptest::collection::vec("[0-9]{1,6}", 1..20),
        data in proptest::collection::vec(any::<u8>(), 1..256),
        new_value in "[a-z]{0,200}",
    ) {
        let container = mk_xisf(&keywords_xml(&values), "", "", &data);
        let path = scratch_path();

        std::fs::write(&path, &container).unwrap();
        Header::update_file(&path, |_| Ok(())).unwrap();
        prop_assert_eq!(&std::fs::read(&path).unwrap(), &container);

        Header::update_file(&path, |h| {
            h.set("K0", new_value.as_str())?;
            Ok(())
        })
        .unwrap();
        let edited = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).ok();

        prop_assert_eq!(attachment_data(&edited), data.as_slice());
        let header = Header::parse(&edited).unwrap();
        prop_assert_eq!(header.get_str("K0").unwrap(), Some(new_value.as_str()));
        for (i, v) in values.iter().enumerate().skip(1) {
            prop_assert_eq!(header.get_str(format!("K{i}").as_str()).unwrap(), Some(v.as_str()));
        }
    }
}
