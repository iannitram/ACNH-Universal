//! The Saves page's view model (SPEC.md M6, M7): the island card, the backups list (newest
//! first), the backup folder and Restore (`docs/design/continue-screen.md`, "Saves"). Plain
//! Rust, so it is tested without a window.

use crate::vm::Nav;
use acnh_core::{backup, saves, Result};
use std::path::PathBuf;

/// How many backup rows the page shows at once.
pub const PAGE_ROWS: usize = 3;

/// Where Restore is: nothing asked, a backup waiting for a second Accept, or how it went.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum RestorePhase {
    #[default]
    Idle,
    /// The backup (its name) waits for a fresh Accept on the same row.
    Confirming(String),
    /// Restored: the backup's name and the backup made of the island it replaced, if any.
    Done { name: String, kept: Option<String> },
    /// Restore failed: the backup's name and the redacted reason.
    Failed { name: String, reason: String },
}

/// What a press on the Saves page asks the shell to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavesStep {
    /// Only the page changed.
    Stay,
    /// Back: close the page.
    Close,
    /// Accept on the button row: Sync now when it can run, otherwise Back.
    Buttons,
    /// Accept twice on one backup: restore it.
    Restore(String),
}

/// The focus on the Saves page: the first shown row, the focused backup (`None` is the button
/// row, where focus starts) and Restore's phase. Backups are indexed newest first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SavesCursor {
    pub offset: usize,
    pub row: Option<usize>,
    pub restore: RestorePhase,
}

impl SavesCursor {
    /// A controller or keyboard press. Up from the buttons goes to the lowest shown backup, Down
    /// from the last backup goes back to the buttons; moving keeps the focused row in view.
    /// Accept on a backup asks to restore it and a second Accept there restores; Back (or a
    /// move) while asking cancels, otherwise Back closes the page.
    pub fn nav(&mut self, backups: &[String], nav: Nav) -> SavesStep {
        self.clamp(backups.len());
        let len = backups.len();
        let confirming = matches!(self.restore, RestorePhase::Confirming(_));
        match nav {
            Nav::Back if confirming => {
                self.restore = RestorePhase::Idle;
                SavesStep::Stay
            }
            Nav::Back => SavesStep::Close,
            Nav::Accept => match self.row {
                None => {
                    self.restore = RestorePhase::Idle;
                    SavesStep::Buttons
                }
                Some(row) => self.ask_or_restore(&backups[row]),
            },
            Nav::Up => {
                self.cancel_confirm();
                self.row = match self.row {
                    None if len > 0 => Some((self.offset + PAGE_ROWS).min(len) - 1),
                    None => None,
                    Some(row) => Some(row.saturating_sub(1)),
                };
                self.keep_row_shown();
                SavesStep::Stay
            }
            Nav::Down => {
                self.cancel_confirm();
                self.row = match self.row {
                    Some(row) if row + 1 < len => Some(row + 1),
                    _ => None,
                };
                self.keep_row_shown();
                SavesStep::Stay
            }
            Nav::Left => {
                self.scroll(len, -1);
                SavesStep::Stay
            }
            Nav::Right => {
                self.scroll(len, 1);
                SavesStep::Stay
            }
            // Prev/Next switch pages (the Continue page model), never the shown rows.
            Nav::Prev | Nav::Next | Nav::Menu | Nav::Quit => SavesStep::Stay,
        }
    }

    /// A click or tap on the `shown`th visible backup row: the same as Accept on it.
    pub fn click_row(&mut self, backups: &[String], shown: usize) -> SavesStep {
        self.clamp(backups.len());
        let row = self.offset + shown;
        let Some(name) = backups.get(row) else {
            return SavesStep::Stay;
        };
        if self.row != Some(row) {
            self.cancel_confirm();
        }
        self.row = Some(row);
        self.ask_or_restore(name)
    }

    /// Move the shown rows by `delta` (the Previous and Next buttons, Left and Right); a
    /// focused backup that leaves the view gives the focus back to the buttons.
    pub fn scroll(&mut self, len: usize, delta: isize) {
        let max = len.saturating_sub(PAGE_ROWS);
        self.offset = self.offset.saturating_add_signed(delta).min(max);
        if self
            .row
            .is_some_and(|row| row < self.offset || row >= self.offset + PAGE_ROWS)
        {
            self.row = None;
            self.cancel_confirm();
        }
    }

    /// Keep the cursor inside a list of `len` backups (the list can change under the page).
    pub fn clamp(&mut self, len: usize) {
        self.offset = self.offset.min(len.saturating_sub(PAGE_ROWS));
        if self.row.is_some_and(|row| row >= len) {
            self.row = None;
            self.cancel_confirm();
        }
    }

    /// The focused backup's place among the shown rows, if one is focused.
    pub fn shown_row(&self) -> Option<usize> {
        self.row.and_then(|row| row.checked_sub(self.offset))
    }

    /// The line under the backups for Restore, empty when there is nothing to say.
    pub fn note(&self) -> String {
        match &self.restore {
            RestorePhase::Idle => String::new(),
            RestorePhase::Confirming(name) => format!(
                "Restore the backup from {}? The island here now is backed up first. Accept \
                 again to restore it, Back to keep the island you have.",
                when(name)
            ),
            RestorePhase::Done {
                name,
                kept: Some(kept),
            } => format!(
                "Restored the backup from {}. The island it replaced is the backup from {}.",
                when(name),
                when(kept)
            ),
            RestorePhase::Done { name, kept: None } => {
                format!("Restored the backup from {}.", when(name))
            }
            RestorePhase::Failed { name, reason } => {
                format!("Could not restore the backup from {}: {reason}", when(name))
            }
        }
    }

    fn ask_or_restore(&mut self, name: &str) -> SavesStep {
        if self.restore == RestorePhase::Confirming(name.to_owned()) {
            self.restore = RestorePhase::Idle;
            return SavesStep::Restore(name.to_owned());
        }
        self.restore = RestorePhase::Confirming(name.to_owned());
        SavesStep::Stay
    }

    fn cancel_confirm(&mut self) {
        if matches!(self.restore, RestorePhase::Confirming(_)) {
            self.restore = RestorePhase::Idle;
        }
    }

    fn keep_row_shown(&mut self) {
        if let Some(row) = self.row {
            if row < self.offset {
                self.offset = row;
            } else if row >= self.offset + PAGE_ROWS {
                self.offset = row + 1 - PAGE_ROWS;
            }
        }
    }
}

/// A backup's stamp (`YYYYmmdd-HHMMSS`, UTC) in words: "2026-01-02 10:15 UTC". Anything else is
/// shown as it is.
pub fn when(name: &str) -> String {
    if !backup::is_stamp(name) {
        return name.to_owned();
    }
    format!(
        "{}-{}-{} {}:{} UTC",
        &name[0..4],
        &name[4..6],
        &name[6..8],
        &name[9..11],
        &name[11..13]
    )
}

/// What the island card says about the save folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IslandCard {
    pub found: bool,
    pub text: String,
}

/// The Saves page for one data root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavesVm {
    data_root: PathBuf,
}

impl SavesVm {
    pub fn new(data_root: impl Into<PathBuf>) -> Self {
        Self {
            data_root: data_root.into(),
        }
    }

    /// `<data root>/user/device_save`.
    pub fn save_dir(&self) -> PathBuf {
        saves::save_dir(&self.data_root)
    }

    /// `<data root>/user/backups`: the folder the Saves page opens.
    pub fn backup_folder(&self) -> PathBuf {
        saves::backups_dir(&self.data_root)
    }

    /// The island card: found when the save folder holds an island.
    pub fn island_card(&self) -> IslandCard {
        match saves::check_island(&self.save_dir()) {
            Ok(()) => IslandCard {
                found: true,
                text: "Your island is ready.".to_owned(),
            },
            Err(error) => IslandCard {
                found: false,
                text: error.to_string(),
            },
        }
    }

    /// The backup names, newest first. Names are time stamps (`YYYYmmdd-HHMMSS`), so the
    /// names sort oldest first and the list is reversed.
    pub fn backups(&self) -> Result<Vec<String>> {
        let mut names = backup::list(&self.backup_folder())?;
        names.reverse();
        Ok(names)
    }

    /// Restore the backup `name` (`backup::restore`): the island here is backed up first as
    /// the stamp of `now` (Unix seconds). Returns the name of that backup, if one was made.
    pub fn restore(&self, name: &str, now: u64) -> Result<Option<String>> {
        let kept = backup::restore(
            &self.save_dir(),
            &self.backup_folder(),
            name,
            &backup::stamp(now),
        )?;
        Ok(kept.and_then(|path| path.file_name().map(|n| n.to_string_lossy().into_owned())))
    }
}

#[cfg(test)]
mod tests {
    use super::{when, RestorePhase, SavesCursor, SavesStep, SavesVm};
    use crate::vm::{scratch, Nav};
    use std::fs;

    fn names(count: usize) -> Vec<String> {
        (0..count)
            .map(|day| format!("202601{:02}-101500", 28 - day))
            .collect()
    }

    #[test]
    fn focus_starts_on_the_buttons_and_accept_there_is_the_buttons() {
        let backups = names(2);
        let mut cursor = SavesCursor::default();
        assert_eq!(cursor.nav(&backups, Nav::Accept), SavesStep::Buttons);
        assert_eq!(cursor.row, None);
        assert_eq!(cursor.nav(&backups, Nav::Back), SavesStep::Close);
    }

    #[test]
    fn up_and_down_move_through_the_backups_and_keep_the_row_shown() {
        let backups = names(5);
        let mut cursor = SavesCursor::default();
        cursor.nav(&backups, Nav::Up);
        assert_eq!(
            cursor.row,
            Some(2),
            "Up from the buttons: the lowest shown backup"
        );
        cursor.nav(&backups, Nav::Down);
        cursor.nav(&backups, Nav::Down);
        assert_eq!((cursor.row, cursor.offset), (Some(4), 2));
        assert_eq!(cursor.shown_row(), Some(2));
        cursor.nav(&backups, Nav::Down);
        assert_eq!(cursor.row, None, "Down from the last backup: the buttons");
        cursor.nav(&backups, Nav::Up);
        for _ in 0..6 {
            cursor.nav(&backups, Nav::Up);
        }
        assert_eq!((cursor.row, cursor.offset), (Some(0), 0));
        assert_eq!(SavesCursor::default().nav(&[], Nav::Up), SavesStep::Stay);
    }

    #[test]
    fn restore_needs_a_second_accept_on_the_same_backup() {
        let backups = names(3);
        let mut cursor = SavesCursor::default();
        cursor.nav(&backups, Nav::Up);
        assert_eq!(cursor.nav(&backups, Nav::Accept), SavesStep::Stay);
        assert_eq!(
            cursor.restore,
            RestorePhase::Confirming("20260126-101500".into())
        );
        assert!(cursor.note().contains("2026-01-26 10:15 UTC"));
        assert!(cursor.note().contains("backed up first"));
        assert_eq!(
            cursor.nav(&backups, Nav::Accept),
            SavesStep::Restore("20260126-101500".into())
        );
        assert_eq!(cursor.restore, RestorePhase::Idle);
    }

    #[test]
    fn back_or_a_move_while_asking_cancels_without_closing() {
        let backups = names(3);
        let mut cursor = SavesCursor::default();
        cursor.nav(&backups, Nav::Up);
        cursor.nav(&backups, Nav::Accept);
        assert_eq!(cursor.nav(&backups, Nav::Back), SavesStep::Stay);
        assert_eq!(cursor.restore, RestorePhase::Idle);
        cursor.nav(&backups, Nav::Accept);
        cursor.nav(&backups, Nav::Up);
        assert_eq!(cursor.restore, RestorePhase::Idle);
        assert_eq!(
            cursor.nav(&backups, Nav::Accept),
            SavesStep::Stay,
            "the press after a move asks again, it never restores"
        );
    }

    #[test]
    fn a_click_asks_and_a_second_click_on_the_same_row_restores() {
        let backups = names(5);
        let mut cursor = SavesCursor::default();
        cursor.scroll(backups.len(), 1);
        assert_eq!(cursor.click_row(&backups, 0), SavesStep::Stay);
        assert_eq!(cursor.row, Some(1));
        assert_eq!(cursor.click_row(&backups, 2), SavesStep::Stay);
        assert_eq!(
            cursor.restore,
            RestorePhase::Confirming("20260125-101500".into())
        );
        assert_eq!(
            cursor.click_row(&backups, 2),
            SavesStep::Restore("20260125-101500".into())
        );
        assert_eq!(cursor.click_row(&backups, 9), SavesStep::Stay);
    }

    #[test]
    fn scrolling_a_focused_backup_out_of_view_hands_focus_to_the_buttons() {
        let backups = names(5);
        let mut cursor = SavesCursor::default();
        cursor.nav(&backups, Nav::Up);
        cursor.nav(&backups, Nav::Up);
        cursor.nav(&backups, Nav::Up);
        assert_eq!(cursor.row, Some(0));
        cursor.nav(&backups, Nav::Right);
        assert_eq!((cursor.row, cursor.offset), (None, 1));
        cursor.scroll(backups.len(), 9);
        assert_eq!(cursor.offset, 2);
        cursor.clamp(1);
        assert_eq!(cursor.offset, 0);
    }

    #[test]
    fn prev_and_next_leave_the_rows_and_left_and_right_scroll_them() {
        let backups = names(5);
        let mut cursor = SavesCursor::default();
        cursor.nav(&backups, Nav::Up);
        let focused = cursor.clone();
        for nav in [Nav::Next, Nav::Prev, Nav::Next] {
            assert_eq!(cursor.nav(&backups, nav), SavesStep::Stay);
            assert_eq!(cursor, focused);
        }
        cursor.nav(&backups, Nav::Down);
        assert_eq!((cursor.row, cursor.offset), (Some(3), 1));

        let mut cursor = SavesCursor::default();
        cursor.nav(&backups, Nav::Right);
        assert_eq!(cursor.offset, 1);
        cursor.nav(&backups, Nav::Left);
        assert_eq!(cursor.offset, 0);
    }

    #[test]
    fn the_note_says_how_the_restore_went() {
        let done = SavesCursor {
            restore: RestorePhase::Done {
                name: "20260101-000000".into(),
                kept: Some("20260102-093000".into()),
            },
            ..SavesCursor::default()
        };
        assert_eq!(
            done.note(),
            concat!(
                "Restored the backup from 2026-01-01 00:00 UTC. The island it replaced is the ",
                "backup from 2026-01-02 09:30 UTC."
            )
        );
        let failed = SavesCursor {
            restore: RestorePhase::Failed {
                name: "20260101-000000".into(),
                reason: "main.dat missing".into(),
            },
            ..SavesCursor::default()
        };
        assert!(failed.note().ends_with(": main.dat missing"));
        assert_eq!(SavesCursor::default().note(), "");
        assert_eq!(when("island 1"), "island 1");
    }

    #[test]
    fn restore_puts_a_backup_back_and_keeps_the_island_it_replaced() {
        let root = scratch("saves-restore");
        let vm = SavesVm::new(&root);
        for (dir, body) in [
            (vm.save_dir(), "now"),
            (vm.backup_folder().join("20260101-000000"), "old"),
        ] {
            for file in acnh_core::saves::REQUIRED {
                let path = dir.join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, body).unwrap();
            }
        }
        // 2026-01-02 00:00:00 UTC.
        let kept = vm.restore("20260101-000000", 1_767_312_000).unwrap();
        assert_eq!(kept.as_deref(), Some("20260102-000000"));
        assert_eq!(
            fs::read_to_string(vm.save_dir().join("main.dat")).unwrap(),
            "old"
        );
        assert!(vm.island_card().found);
        assert!(vm.restore("20251231-000000", 1_767_312_001).is_err());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn backups_are_listed_newest_first() {
        let root = scratch("backups-newest-first");
        let backups = SavesVm::new(&root).backup_folder();
        for stamp in ["20260102-101500", "20250101-000000", "20260102-093000"] {
            fs::create_dir_all(backups.join(stamp)).ok();
        }
        let vm = SavesVm::new(&root);
        let names = vm.backups().ok();
        assert_eq!(
            names,
            Some(vec![
                "20260102-101500".to_owned(),
                "20260102-093000".to_owned(),
                "20250101-000000".to_owned(),
            ])
        );
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn island_card_says_when_there_is_no_island() {
        let root = scratch("island-card-missing");
        let card = SavesVm::new(&root).island_card();
        assert!(!card.found);
        assert!(card.text.contains("no island"));
        fs::remove_dir_all(&root).ok();
    }
}
