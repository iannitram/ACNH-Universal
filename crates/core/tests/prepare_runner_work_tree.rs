//! `Prepare` runner guard tests ensuring preparation refuses output directories inside a Git work tree (`SPEC.md` M14, `#774`).
// Prepare runner tests: the desktop targets refuse a prepared folder inside a git work tree
// before any stage runs (SPEC M14, #774), as the Apple and Android targets do.
mod common;

use common::*;

/// The desktop targets, which had no pre-flight before #774, each with the hub that builds it.
const DESKTOP: [(Os, Hub); 2] = [(Os::Linux, Hub::StrixHalo), (Os::Windows, Hub::Desktop)];

#[test]
fn a_desktop_prepared_folder_inside_a_git_work_tree_is_refused_before_any_stage() {
    for (target, hub) in DESKTOP {
        let req = request(&format!("in-git-{target:?}"), target);
        let mut fake = Fake::default();
        // Git says the folder is inside a work tree.
        fake.tools.push(("git", "true\n"));
        let mut seen = vec![];
        let error =
            prepare_with(&req, hub, &mut fake, Path::new("/h"), &mut |s| seen.push(s)).unwrap_err();
        match error {
            Error::Build(message) => {
                assert!(message.contains("inside a git work tree"), "{message}");
                assert!(!message.contains("Apple"), "{message}");
            }
            other => panic!("{target:?}: {other:?}"),
        }
        assert!(fake.ran.is_empty(), "{target:?}: {:?}", fake.ran);
        assert!(seen.is_empty(), "{target:?}: {seen:?}");
        assert!(fake.args.is_empty(), "{target:?}: {:?}", fake.args);
        // Git was asked about the prepared folder itself.
        let git = fake
            .probed
            .iter()
            .find(|p| p.starts_with("git -C "))
            .unwrap();
        assert!(git.contains("rev-parse --is-inside-work-tree"), "{git}");
        assert!(
            git.contains(&req.out.display().to_string()),
            "{target:?}: {git}"
        );
    }
}

#[test]
fn a_desktop_prepared_folder_outside_any_work_tree_is_accepted() {
    for (target, hub) in DESKTOP {
        // Git answers that the folder is no repository (the fake's default).
        let req = request(&format!("no-git-{target:?}"), target);
        let mut fake = Fake::default();
        let mut seen = vec![];
        let out =
            prepare_with(&req, hub, &mut fake, Path::new("/h"), &mut |s| seen.push(s)).unwrap();
        assert_eq!(out, req.out);
        assert_eq!(seen, STAGES.to_vec(), "{target:?}");
        assert!(fake.probed.iter().any(|p| p.starts_with("git -C ")));
        // Git says `false`: a folder in a repository's `.git`, or one it ignores.
        let req = request(&format!("git-false-{target:?}"), target);
        let mut fake = Fake::default();
        fake.tools.push(("git", "false\n"));
        prepare_with(&req, hub, &mut fake, Path::new("/h"), &mut |_| {}).unwrap();
    }
}

#[test]
fn a_desktop_prepare_fails_closed_when_git_cannot_answer() {
    for (target, hub) in DESKTOP {
        let req = request(&format!("git-missing-{target:?}"), target);
        let mut fake = Fake {
            no_git: true,
            ..Fake::default()
        };
        let mut seen = vec![];
        let error =
            prepare_with(&req, hub, &mut fake, Path::new("/h"), &mut |s| seen.push(s)).unwrap_err();
        assert!(
            matches!(&error, Error::Build(message) if message.contains("cannot tell")),
            "{target:?}: {error:?}"
        );
        assert!(fake.ran.is_empty() && seen.is_empty(), "{target:?}");
    }
}

#[test]
fn a_desktop_prepared_folder_not_yet_made_is_checked_at_its_nearest_parent() {
    // `build --out` may name a folder that does not exist yet: git is asked about the
    // nearest folder above it that does, so a new folder inside a checkout is refused too.
    for (target, hub) in DESKTOP {
        let mut req = request(&format!("new-out-{target:?}"), target);
        let parent = req.out.clone();
        req.out = parent.join("not").join("made");
        let mut fake = Fake::default();
        fake.tools.push(("git", "true\n"));
        let error = prepare_with(&req, hub, &mut fake, Path::new("/h"), &mut |_| {}).unwrap_err();
        assert!(
            matches!(&error, Error::Build(message) if message.contains("git work tree")),
            "{target:?}: {error:?}"
        );
        assert!(!req.out.exists(), "{target:?}: the folder was made");
        let git = fake
            .probed
            .iter()
            .find(|p| p.starts_with("git -C "))
            .unwrap();
        assert!(git.contains(&parent.display().to_string()), "{git}");
        assert!(!git.contains("made"), "{git}");
    }
}
