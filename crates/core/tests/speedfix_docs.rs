//! The SpeedFix docs say where Prepare finds the code patch today (#780): the names and
//! places `find_speedfix_patch` reads, not the `tools/setup_60fps.sh` deleted in #327.

use std::fs;
use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

const DOCS: [&str; 4] = [
    "README.md",
    "prepare/recomp/acnh/SPEEDFIX.md",
    "docs/NATIVE60.md",
    "docs/VERSIONS.md",
];

#[test]
fn no_speedfix_doc_names_the_deleted_setup_script() {
    for doc in DOCS {
        let text = fs::read_to_string(repo().join(doc)).unwrap();
        assert!(
            !text.contains("setup_60fps"),
            "{doc} still names tools/setup_60fps.sh"
        );
    }
}

#[test]
fn the_speedfix_docs_name_the_patch_prepare_reads() {
    for doc in DOCS {
        let text = fs::read_to_string(repo().join(doc)).unwrap();
        assert!(
            text.contains("speedfix_main.pchtxt"),
            "{doc} does not name speedfix_main.pchtxt"
        );
    }
    for doc in [
        "README.md",
        "prepare/recomp/acnh/SPEEDFIX.md",
        "docs/NATIVE60.md",
    ] {
        let text = fs::read_to_string(repo().join(doc)).unwrap();
        for needle in ["speedfix_main_302.pchtxt", "exefs/", "private/mods_cache/"] {
            assert!(text.contains(needle), "{doc} does not name {needle}");
        }
    }
}

#[test]
fn speedfix_md_says_which_build_reads_the_in_repo_copies() {
    let text = fs::read_to_string(repo().join("prepare/recomp/acnh/SPEEDFIX.md")).unwrap();
    for needle in ["recomp.cmake", "acnh_prepare", "find_speedfix_patch"] {
        assert!(text.contains(needle), "SPEEDFIX.md does not name {needle}");
    }
}
