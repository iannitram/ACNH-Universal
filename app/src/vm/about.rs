//! About view model: upstream credits, copied project credits, licences,
//! Slint attribution notice, and list of fixes offered upstream (SPEC.md M8).

/// One project credited in About.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectCredit {
    pub name: &'static str,
    pub licence: &'static str,
    pub role: &'static str,
}

/// Upstream project credit.
pub const UPSTREAM_CREDIT: ProjectCredit = ProjectCredit {
    name: "Nycolazs/ACNHRecomp",
    licence: "MIT",
    role: "Upstream: recompilation, runtime, launcher, and releases",
};

// This list mirrors the project table in ROADMAP.md.
/// Copied and referenced open-source projects credited with their licences.
pub const COPIED_PROJECTS: &[ProjectCredit] = &[
    ProjectCredit {
        name: "iannitram/totk-universal",
        licence: "MIT",
        role: "Launcher architecture, Continue screen brief, core modules",
    },
    ProjectCredit {
        name: "iannitram/save-relay",
        licence: "MIT",
        role: "Cross-device save synchronization",
    },
    ProjectCredit {
        name: "cesar527/ACNHRecomp",
        licence: "MIT",
        role: "Thermal governor and handheld power modes",
    },
    ProjectCredit {
        name: "ZUlxian/ACNHRecomp",
        licence: "MIT",
        role: "Game folder import, Windows port and 16:10 fixes",
    },
    ProjectCredit {
        name: "fedebuonco/nxrt, nxrt-frontend",
        licence: "Unlicense",
        role: "Yield back-off copied (kernel/state.rs); one shared runtime and launcher prior art",
    },
    ProjectCredit {
        name: "slint-ui/slint",
        licence: "Royalty-Free (Attribution)",
        role: "Desktop and mobile user interface framework",
    },
    ProjectCredit {
        name: "iannitram/craft-libs",
        licence: "MIT OR Apache-2.0",
        role: "Atomic file writes",
    },
    ProjectCredit {
        name: "aquynh/capstone",
        licence: "BSD-3-Clause (LLVM tables: LLVM licence)",
        role: "ARM64 disassembler for the recompilers (also in the players' Rust library)",
    },
    ProjectCredit {
        name: "YousefMohsen0/ACNHRecomp",
        licence: "MIT",
        role: "Zero-copy buffers on Mali (off by default)",
    },
    ProjectCredit {
        name: "marcantoinewilly/ACNHRecomp",
        licence: "MIT",
        role: "Polygon offset enables per mode",
    },
    ProjectCredit {
        name: "darkwingduck32/ACNHRecomp",
        licence: "MIT",
        role: "Scene memory reserve for Kapp'n's boat tours on 3.0.3",
    },
    ProjectCredit {
        name: "Rafacasari/ACNHRecomp",
        licence: "MIT",
        role: "Shader memory freed after load; tool ring steady under DLSS / FSR",
    },
    ProjectCredit {
        name: "webm/libvpx",
        licence: "BSD-3-Clause",
        role: "VP8 and VP9 decoding for the movies",
    },
    ProjectCredit {
        name: "xiph/vorbis",
        licence: "BSD-3-Clause",
        role: "Vorbis audio for the movies",
    },
    ProjectCredit {
        name: "RustCrypto/block-ciphers",
        licence: "MIT OR Apache-2.0",
        role: "AES (the aes crate) for the save unlinker",
    },
    ProjectCredit {
        name: "RustCrypto/block-modes",
        licence: "MIT OR Apache-2.0",
        role: "CTR mode (the ctr crate) for the save unlinker",
    },
    ProjectCredit {
        name: "bylaws/libadrenotools",
        licence: "BSD-2-Clause",
        role: "Loads the Turnip GPU driver on Android",
    },
    ProjectCredit {
        name: "KhronosGroup/MoltenVK",
        licence: "Apache-2.0",
        role: "Vulkan on Metal in the iOS player",
    },
    ProjectCredit {
        name: "libsdl-org/SDL",
        licence: "Zlib",
        role: "Window, input and audio of the players",
    },
    ProjectCredit {
        name: "KhronosGroup/SPIRV-Cross",
        licence: "Apache-2.0",
        role: "Shader translation in the player build",
    },
    ProjectCredit {
        name: "KhronosGroup/Vulkan-Headers",
        licence: "Apache-2.0",
        role: "Vulkan headers the players compile against",
    },
    ProjectCredit {
        name: "zlib",
        licence: "Zlib",
        role: "Compression library the players link on desktop",
    },
    ProjectCredit {
        name: "tmouh/acnh-60fps",
        licence: "CC BY-NC 4.0",
        role: "60 FPS SpeedFix patch (on by default on computers, off on Android and iPhone/iPad)",
    },
    ProjectCredit {
        name: "Mesa Turnip",
        licence: "MIT",
        role: "Vulkan driver for Adreno on Android",
    },
    ProjectCredit {
        name: "ziglang/zig",
        licence: "MIT",
        role: "Toolchain the desktop preparation runs",
    },
    ProjectCredit {
        name: "Ryujinx/Ryubing",
        licence: "MIT",
        role: "Shader translator behind the desktop shader tool",
    },
    ProjectCredit {
        name: "notofonts/latin-greek-cyrillic",
        licence: "SIL OFL 1.1",
        role: "Noto Sans, the launcher's font",
    },
    ProjectCredit {
        name: "hafontia/Fredoka-One",
        licence: "SIL OFL 1.1",
        role: "Fredoka, a font of the players' menus",
    },
    ProjectCredit {
        name: "googlefonts/nunito",
        licence: "SIL OFL 1.1",
        role: "Nunito, a font of the players' menus",
    },
    ProjectCredit {
        name: "notofonts/noto-cjk",
        licence: "SIL OFL 1.1",
        role: "Noto Sans SC and KR subsets, CJK fonts of the players' menus",
    },
    ProjectCredit {
        name: "Lucide",
        licence: "ISC (icons from Feather: MIT)",
        role: "Icons of the players' menus",
    },
    ProjectCredit {
        name: "Rust crates",
        licence: "see licences/rust-crates.txt",
        role: "Libraries linked into the launcher and command line",
    },
];

/// Slint attribution notice required by its royalty-free licence (ADR 0003).
pub const SLINT_NOTICE: &str =
    "GUI powered by Slint (https://slint.dev). Copyright © SixtyFPS GmbH. Licensed under the Slint Royalty-Free License.";

/// Default embedded data for fixes of ours offered upstream.
pub const DEFAULT_OFFERED_FIXES: &str = include_str!("offered_fixes.txt");

/// One fix of ours offered upstream (SPEC.md M8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferedFix {
    pub title: String,
    pub description: String,
    pub link: String,
    pub status: String,
}

impl OfferedFix {
    /// Whether upstream already has this fix.
    pub fn upstream_has_it(&self) -> bool {
        matches!(
            self.status.to_ascii_lowercase().as_str(),
            "upstream" | "landed" | "merged" | "done"
        )
    }

    /// Whether this fix is still offered (pending upstream merge).
    pub fn is_offered(&self) -> bool {
        !self.upstream_has_it()
    }
}

/// Parses the offered fixes text data.
pub fn parse_offered_fixes(text: &str) -> Vec<OfferedFix> {
    let mut fixes = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        let parts: Vec<&str> = trimmed.split('|').map(|s| s.trim()).collect();
        if parts.len() >= 2 {
            let (title, desc, link, status) = match parts.len() {
                2 => (parts[0], parts[0], parts[1], "offered"),
                3 => (parts[0], parts[0], parts[1], parts[2]),
                _ => (parts[0], parts[1], parts[2], parts[3]),
            };
            fixes.push(OfferedFix {
                title: title.to_owned(),
                description: desc.to_owned(),
                link: link.to_owned(),
                status: status.to_owned(),
            });
        }
    }
    fixes
}

/// View model for the About page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AboutVm {
    upstream: ProjectCredit,
    credits: Vec<ProjectCredit>,
    fixes: Vec<OfferedFix>,
    slint_notice: String,
}

impl Default for AboutVm {
    fn default() -> Self {
        Self::new()
    }
}

impl AboutVm {
    pub fn new() -> Self {
        Self {
            upstream: UPSTREAM_CREDIT,
            credits: COPIED_PROJECTS.to_vec(),
            fixes: parse_offered_fixes(DEFAULT_OFFERED_FIXES),
            slint_notice: SLINT_NOTICE.to_owned(),
        }
    }

    pub fn upstream(&self) -> &ProjectCredit {
        &self.upstream
    }

    pub fn credits(&self) -> &[ProjectCredit] {
        &self.credits
    }

    /// List of fixes of ours offered upstream, shown until upstream has them (SPEC.md M8).
    pub fn offered_fixes(&self) -> Vec<&OfferedFix> {
        self.fixes.iter().filter(|f| f.is_offered()).collect()
    }

    pub fn slint_notice(&self) -> &str {
        &self.slint_notice
    }

    /// The launcher's version (`CARGO_PKG_VERSION`).
    pub fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    /// The build id: the first 12 characters of `ACNH_BUILD_ID`, which `build.rs` sets from
    /// the release's commit, this checkout's `HEAD` or `dev`.
    pub fn build_id(&self) -> &'static str {
        first_chars(env!("ACNH_BUILD_ID"), 12)
    }

    /// The line under About's title: "Version 0.12.0, build 1a2b3c4d5e6f".
    pub fn version_line(&self) -> String {
        format!("Version {}, build {}", self.version(), self.build_id())
    }
}

/// The first `count` characters of `text` (all of it when it is shorter).
fn first_chars(text: &str, count: usize) -> &str {
    text.char_indices()
        .nth(count)
        .map_or(text, |(end, _)| &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    // The helper `build.rs` picks `ACNH_BUILD_ID` with (`app/build_id.rs`).
    use crate::build_id;

    #[test]
    fn test_about_shows_version_and_build_id() {
        let about = AboutVm::new();
        assert_eq!(about.version(), env!("CARGO_PKG_VERSION"));
        let id = about.build_id();
        assert!(
            id == "dev"
                || ((1..=12).contains(&id.len())
                    && id
                        .chars()
                        .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase())),
            "build id {id:?}"
        );
        let line = about.version_line();
        assert_eq!(
            line,
            format!("Version {}, build {id}", env!("CARGO_PKG_VERSION"))
        );
        assert!(line.contains(about.version()) && line.contains(id));
        // A release build (`ACNH_SOURCE_COMMIT=0123456789abcdef`) shows `0123456789ab`.
        if let Some(commit) = option_env!("ACNH_SOURCE_COMMIT").filter(|c| !c.trim().is_empty()) {
            assert_eq!(id, build_id::pick(Some(commit), None));
        }
    }

    #[test]
    fn test_build_id_prefers_the_release_commit_then_git_then_dev() {
        use build_id::pick;

        assert_eq!(
            pick(Some("0123456789abcdef"), Some("fedcba987654")),
            "0123456789ab"
        );
        assert_eq!(pick(Some(" 0123456789ABCDEF\n"), None), "0123456789ab");
        assert_eq!(pick(Some(""), Some("1a2b3c4d5e6f")), "1a2b3c4d5e6f");
        assert_eq!(pick(None, Some("1a2b3c")), "1a2b3c");
        assert_eq!(pick(None, None), "dev");
        assert_eq!(pick(Some("  "), Some("")), "dev");
    }

    #[test]
    fn test_first_chars_keeps_at_most_twelve() {
        assert_eq!(first_chars("0123456789abcdef", 12), "0123456789ab");
        assert_eq!(first_chars("dev", 12), "dev");
    }

    #[test]
    fn test_view_model_reads_offered_fixes_and_checks_slint_notice() {
        let vm = AboutVm::new();

        // The Slint notice must be present
        assert!(!vm.slint_notice().is_empty());
        assert!(vm.slint_notice().contains("Slint"));
        assert!(vm.slint_notice().contains("https://slint.dev"));

        // Upstream and copied projects credited
        assert_eq!(vm.upstream().name, "Nycolazs/ACNHRecomp");
        assert_eq!(vm.upstream().licence, "MIT");
        assert!(vm
            .credits()
            .iter()
            .any(|c| c.name == "iannitram/totk-universal"));
        assert!(vm
            .credits()
            .iter()
            .any(|c| c.name == "iannitram/save-relay"));
        assert!(vm.credits().iter().any(|c| c.name == "slint-ui/slint"));

        // The shipped file has no entries until real upstream PRs exist.
        assert!(vm.offered_fixes().is_empty());
        assert!(!vm.credits().iter().any(|c| c.name.contains("Norviah")));
    }

    #[test]
    fn test_parse_offered_fixes_fixture() {
        // Fixture only; not real data.
        let text = "# c\nExample fix | https://example.invalid/pr/1 | offered\n\
                    Landed example | https://example.invalid/pr/2 | upstream\n";
        let fixes = parse_offered_fixes(text);
        assert_eq!(fixes.len(), 2);
        assert_eq!(fixes[0].link, "https://example.invalid/pr/1");
        assert!(fixes[0].is_offered());
        assert!(fixes[1].upstream_has_it());
    }

    #[test]
    fn test_notice_names_every_credited_project() {
        // NOTICE (the repo root) lists every project this page credits, so the two cannot drift (issue #329).
        let notice = include_str!("../../../NOTICE");
        assert!(notice.contains(UPSTREAM_CREDIT.name));
        for credit in COPIED_PROJECTS {
            assert!(
                notice.contains(credit.name),
                "NOTICE does not name {}",
                credit.name
            );
        }
    }

    /// `owner/repo` of every `](https://github.com/owner/repo...)` link in `text`.
    fn github_projects(text: &str) -> Vec<String> {
        const LINK: &str = "](https://github.com/";
        let mut out = Vec::new();
        let mut rest = text;
        while let Some(at) = rest.find(LINK) {
            rest = &rest[at + LINK.len()..];
            let end = rest.find(')').unwrap_or(rest.len());
            let mut parts = rest[..end].split('/');
            if let (Some(owner), Some(repo)) = (parts.next(), parts.next()) {
                out.push(format!("{owner}/{repo}"));
            }
        }
        out
    }

    #[test]
    fn test_about_credits_every_github_project_notice_links() {
        // About credits the same projects as NOTICE, the other way round from the test above (issue #776).
        let notice = include_str!("../../../NOTICE");
        let projects = github_projects(notice);
        assert!(projects.iter().any(|p| p == "Rafacasari/ACNHRecomp"));
        let names: Vec<String> = std::iter::once(&UPSTREAM_CREDIT)
            .chain(COPIED_PROJECTS)
            .map(|c| c.name.to_ascii_lowercase())
            .collect();
        for project in projects {
            let want = project.to_ascii_lowercase();
            assert!(
                names.iter().any(|n| n.contains(&want)),
                "About does not credit {project}, which NOTICE links"
            );
        }
    }

    #[test]
    fn test_github_projects_reads_links() {
        let text =
            "- [a/b](https://github.com/a/b), x\n- [c/d, e](https://github.com/c/d/tree/123) y\n";
        assert_eq!(github_projects(text), vec!["a/b", "c/d"]);
    }

    #[test]
    fn test_notice_names_every_peers_import() {
        // Every row of PEERS.md's Imported code table is in NOTICE: the source repo and each file path (issue #776).
        let notice = include_str!("../../../NOTICE");
        let peers = include_str!("../../../PEERS.md");
        let table = &peers[peers
            .find("## Imported code")
            .expect("PEERS.md has an Imported code table")..];
        let rows: Vec<&str> = table
            .lines()
            .filter(|l| l.starts_with("| ") && !l.starts_with("| Here") && !l.starts_with("|---"))
            .collect();
        assert!(
            rows.len() >= 9,
            "Imported code table has {} rows",
            rows.len()
        );
        for row in rows {
            let cells: Vec<&str> = row.split(" | ").collect();
            let source = cells[1].split_whitespace().next().unwrap();
            assert!(
                notice.contains(source),
                "NOTICE does not name {source} ({row})"
            );
            for (i, path) in cells[0].split('`').enumerate() {
                if i % 2 == 0 || !path.contains('/') || path.contains(' ') {
                    continue;
                }
                // A glob names its folder.
                let path = if path.contains('*') {
                    &path[..=path.rfind('/').unwrap()]
                } else {
                    path
                };
                assert!(notice.contains(path), "NOTICE does not name {path} ({row})");
            }
        }
    }

    #[test]
    fn test_nxrt_credit_sits_beside_yield_backoff() {
        // The nxrt credit is the comment right above yield_backoff_sleep_ns, where NOTICE and PEERS.md point.
        let state = include_str!("../../../crates/runtime/src/kernel/state.rs");
        let at = state
            .find("pub const fn yield_backoff_sleep_ns")
            .expect("state.rs has yield_backoff_sleep_ns");
        let comment: Vec<&str> = state[..at]
            .lines()
            .rev()
            .take_while(|l| l.starts_with("//"))
            .collect();
        assert!(comment
            .iter()
            .any(|l| l.contains("fedebuonco/nxrt") && l.contains("c41d913")));
        assert!(comment.iter().any(|l| l.contains("Unlicense")));
        let notice = include_str!("../../../NOTICE");
        let peers = include_str!("../../../PEERS.md");
        assert!(notice.contains("`crates/runtime/src/kernel/state.rs` (`yield_backoff_sleep_ns`"));
        assert!(peers.contains("| `crates/runtime/src/kernel/state.rs` (`yield_backoff_sleep_ns`"));
        assert!(!notice.contains("- `runtime/src/yield_backoff.h`"));
    }

    #[test]
    fn test_speedfix_default_matches_m16() {
        // M16 (2026-12-03, #669): SpeedFix is on by default on a computer and off on Android and iPhone/iPad.
        let notice = include_str!("../../../NOTICE");
        let speedfix = COPIED_PROJECTS
            .iter()
            .find(|c| c.name == "tmouh/acnh-60fps")
            .expect("About credits tmouh/acnh-60fps");
        assert!(speedfix
            .role
            .contains("on by default on computers, off on Android and iPhone/iPad"));
        let notice = notice.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(notice.contains("on by default on computers and off on Android and iPhone/iPad"));
        assert!(!notice.contains("it is off by default"));
    }

    #[test]
    fn test_default_view_model_matches_parsed_fixes() {
        let vm = AboutVm::default();
        assert!(vm.offered_fixes().is_empty());
        assert!(vm.slint_notice().contains("Slint"));
    }
}
