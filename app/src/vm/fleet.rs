//! The Fleet page (`FleetState` in docs/design/continue-screen.md): one row per paired device
//! from the hub's fleet records, the hub row (on or off, a device waiting to pair with its six
//! digits), Pair a device, Share this build on a hub, and the focus that walks them.
use acnh_core::fleet::{self, DeviceRecord, Drift};
use acnh_core::platform::AppDirs;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetRow {
    pub device: String,
    pub details: String,
    pub status: String,
    pub drifting: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetVm {
    pub rows: Vec<FleetRow>,
    pub message: String,
    pub comparison: String,
}

impl FleetVm {
    pub fn load(dirs: &AppDirs, current: Option<&DeviceRecord>, now: u64) -> Self {
        let paired: Vec<String> = acnh_core::hub::read_peers(dirs)
            .unwrap_or_default()
            .into_iter()
            .map(|peer| peer.device)
            .collect();
        match acnh_core::hub::read_fleet(dirs) {
            Ok(records) => Self::from_records(&records, current, now).with_paired(&paired),
            Err(_) => Self {
                rows: vec![],
                message: "Could not read fleet records.".into(),
                comparison: String::new(),
            },
        }
    }

    pub fn from_records(
        records: &[DeviceRecord],
        current: Option<&DeviceRecord>,
        now: u64,
    ) -> Self {
        let synced = |record: &DeviceRecord| (1..=now).contains(&record.last_sync_unix);
        let reference = current.or_else(|| {
            records
                .iter()
                .filter(|record| synced(record))
                .max_by_key(|r| (r.last_sync_unix, &r.device))
                .or_else(|| {
                    records
                        .iter()
                        .filter(|r| !r.version.is_empty() || !r.build_id.is_empty())
                        .min_by(|a, b| a.device.cmp(&b.device))
                })
        });
        let comparison = match (current, reference) {
            (Some(r), _) => format!("Comparing with this device: {}", r.device),
            (None, Some(r)) if synced(r) => {
                format!("Comparing with latest synced device: {}", r.device)
            }
            (None, Some(r)) => format!("Comparing with device (sync unknown): {}", r.device),
            _ => "No comparison device available".into(),
        };
        let rows = records
            .iter()
            .map(|record| {
                let value = |s: &str| {
                    if s.is_empty() {
                        "Unknown".to_owned()
                    } else {
                        s.to_owned()
                    }
                };
                let sync = if record.last_sync_unix == 0 {
                    "Never or unknown".into()
                } else if record.last_sync_unix > now {
                    "In the future (check clock)".into()
                } else {
                    let seconds = now - record.last_sync_unix;
                    if seconds < 60 {
                        "Just now".into()
                    } else if seconds < 3600 {
                        format!("{} min ago", seconds / 60)
                    } else if seconds < 86400 {
                        format!("{} h ago", seconds / 3600)
                    } else {
                        format!("{} days ago", seconds / 86400)
                    }
                };
                let free = if record.free_bytes == 0 {
                    "Unknown or 0 bytes".into()
                } else {
                    format!("{} bytes", record.free_bytes)
                };
                let (status, drifting) = reference
                    .map(|reference| compare_record(record, reference))
                    .unwrap_or(("Comparison unavailable", false));
                FleetRow {
                    device: format!(
                        "{}{}",
                        record.device,
                        if current.is_some_and(|r| r.device == record.device) {
                            " (this device)"
                        } else {
                            ""
                        }
                    ),
                    details: format!(
                        "{} · Version {} · Build {}\nLast sync: {} · Free space: {}",
                        record.os.key(),
                        value(&record.version),
                        value(&record.build_id),
                        sync,
                        free
                    ),
                    status: status.into(),
                    drifting,
                }
            })
            .collect();
        Self {
            rows,
            message: if records.is_empty() {
                "Only this device so far".into()
            } else {
                String::new()
            },
            comparison,
        }
    }
}

impl FleetVm {
    /// A row for each paired device that has not reported to this hub yet, so a device shows
    /// as soon as it is paired.
    pub fn with_paired(mut self, paired: &[String]) -> Self {
        for device in paired {
            let this = format!("{device} (this device)");
            if self
                .rows
                .iter()
                .any(|row| row.device == *device || row.device == this)
            {
                continue;
            }
            self.rows.push(FleetRow {
                device: device.clone(),
                details: "Paired; it has not reported its build yet".into(),
                status: "Paired".into(),
                drifting: false,
            });
        }
        if !self.rows.is_empty() {
            self.message.clear();
        }
        self
    }
}

/// How many device rows the page shows at once.
pub const ROWS_SHOWN: usize = 3;

/// The hub row's role (`hub_role` in the brief): off (or no hub here), serving, or a device
/// waiting on this hub with the six digits both screens show.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum HubRole {
    #[default]
    None,
    Serving,
    Pairing {
        device: String,
        digits: String,
    },
}

/// Pair a device, from this page: nothing yet, the hub waits for a device, a device's digits
/// are shown (or answered and the device's own Accept is awaited), it paired, or it did not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Pairing {
    #[default]
    Idle,
    Searching,
    Code,
    Paired(String),
    Failed(String),
}

impl Pairing {
    /// The line the page shows for it; empty while idle.
    pub fn line(&self) -> String {
        match self {
            Pairing::Idle => String::new(),
            Pairing::Searching => "On the other device, choose Pull from a hub".into(),
            Pairing::Code => "Waiting for the other device to press Codes match".into(),
            Pairing::Paired(device) => format!("Paired with {device}"),
            Pairing::Failed(reason) => reason.clone(),
        }
    }
}

/// Share this build (a Strix Halo tablet or desktop hub only): on or off, and whether there is
/// a prepared game here to share.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShareRow {
    pub on: bool,
    /// The installed build's game version, when a prepared game is here to share.
    pub version: Option<String>,
}

impl ShareRow {
    /// What is shared, or why nothing can be.
    pub fn line(&self) -> String {
        match (&self.version, self.on) {
            (None, _) => "No build to share yet: Prepare first".into(),
            (Some(version), true) => format!("Sharing {version} with paired devices"),
            (Some(version), false) => format!("Not sharing {version}"),
        }
    }

    /// Something to share, or sharing to stop.
    pub fn enabled(&self) -> bool {
        self.on || self.version.is_some()
    }

    pub fn button(&self) -> &'static str {
        if self.on {
            "Stop sharing"
        } else {
            "Share this build"
        }
    }
}

/// Everything the page shows about this device as a hub (`hub_host::HubController::state`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HubState {
    /// This device can be a hub (`hub_host::role_for`); else Pair a device opens the device
    /// side of pairing.
    pub available: bool,
    /// One line: on or off, where it listens and who is paired.
    pub line: String,
    pub on: bool,
    pub role: HubRole,
    pub pairing: Pairing,
    /// `None`: no Share row (not a hub, or a Mac hub, which cannot serve prepared data).
    pub share: Option<ShareRow>,
}

impl HubState {
    /// `"<device> wants to pair: <digits>"` while a device waits, else empty.
    pub fn waiting_line(&self) -> String {
        match &self.role {
            HubRole::Pairing { device, digits } => format!("{device} wants to pair: {digits}"),
            _ => String::new(),
        }
    }
}

/// A control on the Fleet page, in focus order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Control {
    #[default]
    Pair,
    CodesMatch,
    NotMine,
    Hub,
    Share,
    Previous,
    Next,
    Back,
}

impl Control {
    /// In `index` order (`fleet.slint`'s numbers).
    pub const ALL: [Control; 8] = [
        Control::Pair,
        Control::CodesMatch,
        Control::NotMine,
        Control::Hub,
        Control::Share,
        Control::Previous,
        Control::Next,
        Control::Back,
    ];

    pub fn index(self) -> i32 {
        Self::ALL.iter().position(|c| *c == self).unwrap_or(0) as i32
    }

    pub fn from_index(index: i32) -> Option<Self> {
        usize::try_from(index)
            .ok()
            .and_then(|index| Self::ALL.get(index).copied())
    }
}

/// What a press on the page asks the shell to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    /// Pair a device: on a hub, turn it on and wait; elsewhere, open the device side.
    PairDevice,
    /// Codes match (`true`) or Not mine (`false`) for the waiting device.
    Answer(bool),
    ToggleHub,
    ToggleShare,
    Close,
}

/// The page's own state (`FleetState` in the brief): the list, the hub, the focus and the
/// first row shown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FleetState {
    pub list: FleetVm,
    pub hub: HubState,
    pub focus: Control,
    pub offset: usize,
}

impl Default for FleetVm {
    fn default() -> Self {
        Self::from_records(&[], None, 0)
    }
}

impl FleetState {
    pub fn new(list: FleetVm, hub: HubState) -> Self {
        let mut state = Self {
            list,
            hub,
            focus: Control::Pair,
            offset: 0,
        };
        state.settle();
        state
    }

    /// A fresh list and hub, keeping the focus and offset where they still make sense.
    pub fn update(&mut self, list: FleetVm, hub: HubState) {
        let was_waiting = matches!(self.hub.role, HubRole::Pairing { .. });
        self.list = list;
        self.hub = hub;
        let waiting = matches!(self.hub.role, HubRole::Pairing { .. });
        if waiting && !was_waiting {
            self.focus = Control::CodesMatch;
        }
        self.settle();
    }

    pub fn has_previous(&self) -> bool {
        self.offset > 0
    }

    pub fn has_next(&self) -> bool {
        self.offset + ROWS_SHOWN < self.list.rows.len()
    }

    /// The rows on screen.
    pub fn shown(&self) -> &[FleetRow] {
        let end = (self.offset + ROWS_SHOWN).min(self.list.rows.len());
        &self.list.rows[self.offset.min(end)..end]
    }

    /// "Showing 1–3 of 5" when the list is longer than the page.
    pub fn position(&self) -> String {
        let total = self.list.rows.len();
        if total <= ROWS_SHOWN {
            return String::new();
        }
        format!(
            "Showing {}–{} of {total}",
            self.offset + 1,
            (self.offset + ROWS_SHOWN).min(total)
        )
    }

    /// The controls on screen, in focus order. While a device waits only Codes match, Not mine
    /// and the list's own buttons are offered, so a stray Accept never turns the hub off.
    pub fn controls(&self) -> Vec<Control> {
        let mut controls = Vec::new();
        if matches!(self.hub.role, HubRole::Pairing { .. }) {
            controls.extend([Control::CodesMatch, Control::NotMine]);
        } else {
            controls.push(Control::Pair);
            if self.hub.available {
                controls.push(Control::Hub);
            }
            if self.hub.share.as_ref().is_some_and(ShareRow::enabled) {
                controls.push(Control::Share);
            }
        }
        if self.has_previous() {
            controls.push(Control::Previous);
        }
        if self.has_next() {
            controls.push(Control::Next);
        }
        controls.push(Control::Back);
        controls
    }

    fn settle(&mut self) {
        let max = self.list.rows.len().saturating_sub(ROWS_SHOWN);
        self.offset = self.offset.min(max);
        let controls = self.controls();
        if !controls.contains(&self.focus) {
            self.focus = controls[0];
        }
    }

    /// A pad or key press. Up/Left and Down/Right walk the controls; Accept presses the
    /// focused one; Back is Not mine while a device waits, else it closes the page. Prev/Next
    /// switch pages (the Continue page model), so they do nothing here.
    pub fn handle(&mut self, nav: crate::vm::Nav) -> Action {
        use crate::vm::Nav;
        let controls = self.controls();
        let at = controls
            .iter()
            .position(|control| *control == self.focus)
            .unwrap_or(0);
        match nav {
            Nav::Up | Nav::Left => {
                self.focus = controls[at.saturating_sub(1)];
                Action::None
            }
            Nav::Down | Nav::Right => {
                self.focus = controls[(at + 1).min(controls.len() - 1)];
                Action::None
            }
            Nav::Accept => self.press(self.focus),
            Nav::Back if matches!(self.hub.role, HubRole::Pairing { .. }) => Action::Answer(false),
            Nav::Back => Action::Close,
            _ => Action::None,
        }
    }

    /// A control pressed (Accept on it, or a click or tap). A control not on screen does
    /// nothing.
    pub fn press(&mut self, control: Control) -> Action {
        if !self.controls().contains(&control) {
            return Action::None;
        }
        self.focus = control;
        let action = match control {
            Control::Pair => Action::PairDevice,
            Control::CodesMatch => Action::Answer(true),
            Control::NotMine => Action::Answer(false),
            Control::Hub => Action::ToggleHub,
            Control::Share => Action::ToggleShare,
            Control::Previous => {
                self.offset = self.offset.saturating_sub(1);
                Action::None
            }
            Control::Next => {
                self.offset += 1;
                Action::None
            }
            Control::Back => Action::Close,
        };
        self.settle();
        action
    }
}

fn compare_record(record: &DeviceRecord, reference: &DeviceRecord) -> (&'static str, bool) {
    let versions_known = !record.version.is_empty() && !reference.version.is_empty();
    let builds_known = !record.build_id.is_empty() && !reference.build_id.is_empty();
    match fleet::drift(record, reference) {
        Drift::Version { .. } if versions_known => ("Version differs", true),
        _ if builds_known && record.build_id != reference.build_id => ("Build differs", true),
        Drift::None if versions_known && builds_known => ("Matches", false),
        _ => ("Comparison unavailable", false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acnh_core::platform::Os;
    fn record(name: &str, version: &str, build: &str, sync: u64, free: u64) -> DeviceRecord {
        DeviceRecord {
            device: name.into(),
            os: Os::Linux,
            version: version.into(),
            build_id: build.into(),
            last_sync_unix: sync,
            free_bytes: free,
        }
    }
    #[test]
    fn records_show_fields_and_reference_drift() {
        let a = record("One", "3.0.2", "abc", 100, 1234);
        let b = record("Two", "3.0.3", "def", 200, 0);
        let vm = FleetVm::from_records(&[a.clone(), b.clone()], Some(&a), 260);
        assert!(vm.comparison.contains("this device: One"));
        assert!(vm.rows[0].details.contains("3.0.2") && vm.rows[0].details.contains("abc"));
        assert!(
            vm.rows[0].details.contains("1234 bytes") && vm.rows[0].details.contains("2 min ago")
        );
        assert_eq!(vm.rows[1].status, "Version differs");
        assert!(vm.rows[1].drifting);
        assert!(!vm.rows[0].drifting);
        assert!(vm.rows[1]
            .details
            .contains("Free space: Unknown or 0 bytes"));
        let vm = FleetVm::from_records(&[a, b], None, 260);
        assert!(vm.comparison.contains("latest synced device: Two"));
        assert_eq!(vm.rows[0].status, "Version differs");
    }
    #[test]
    fn unknown_values_are_not_claimed_as_matching_or_drifting() {
        let a = record("One", "", "", 0, 0);
        let b = record("Two", "3.0.2", "build", 0, 0);
        let vm = FleetVm::from_records(&[a.clone(), b], Some(&a), 0);
        assert_eq!(vm.rows[1].status, "Comparison unavailable");
        assert!(vm.rows[0].details.contains("Never or unknown"));
        assert_eq!(
            FleetVm::from_records(&[], None, 0).message,
            "Only this device so far"
        );
    }
    #[test]
    fn loads_records_and_reports_invalid_files_without_echoing_them() {
        let root = crate::vm::scratch("fleet-file");
        std::fs::create_dir_all(&root).unwrap();
        let dirs = AppDirs {
            config: root.clone(),
            data: root.clone(),
        };
        let one = record("One", "3.0.2", "build", 100, 500);
        std::fs::write(
            root.join("fleet.txt"),
            format!("{}\n", fleet::to_line(&one).unwrap()),
        )
        .unwrap();
        assert_eq!(FleetVm::load(&dirs, None, 200).rows.len(), 1);
        std::fs::write(root.join("fleet.txt"), "bad record with private text\n").unwrap();
        let result = FleetVm::load(&dirs, None, 200);
        assert_eq!(result.message, "Could not read fleet records.");
        assert!(result.rows.is_empty());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn same_version_with_another_build_is_marked() {
        let here = record("Here", "3.0.2", "one", 10, 20);
        let other = record("Other", "3.0.2", "two", 20, 30);
        let vm = FleetVm::from_records(&[here.clone(), other], Some(&here), 30);
        assert_eq!(vm.rows[0].status, "Matches");
        assert_eq!(vm.rows[1].status, "Build differs");
    }
    #[test]
    fn build_only_records_get_a_deterministic_comparison() {
        let z = record("Zulu", "3.0.3", "two", 0, 0);
        let a = record("Alpha", "3.0.2", "one", 0, 0);
        let vm = FleetVm::from_records(&[z, a], None, 0);
        assert_eq!(vm.comparison, "Comparing with device (sync unknown): Alpha");
        assert_eq!(vm.rows[0].status, "Version differs");
    }

    fn hub(share: Option<ShareRow>) -> HubState {
        HubState {
            available: true,
            on: true,
            role: HubRole::Serving,
            share,
            ..HubState::default()
        }
    }

    #[test]
    fn a_device_that_asks_to_pair_takes_the_focus_and_back_is_not_mine() {
        let mut state = FleetState::new(FleetVm::default(), hub(None));
        assert_eq!(state.focus, Control::Pair);
        assert_eq!(state.handle(crate::vm::Nav::Back), Action::Close);
        let waiting = HubState {
            role: HubRole::Pairing {
                device: "deck".into(),
                digits: "042042".into(),
            },
            pairing: Pairing::Code,
            ..hub(None)
        };
        state.update(FleetVm::default(), waiting.clone());
        assert_eq!(state.hub.waiting_line(), "deck wants to pair: 042042");
        assert_eq!(state.focus, Control::CodesMatch);
        assert!(
            !state.controls().contains(&Control::Hub),
            "no stray hub off"
        );
        assert_eq!(state.handle(crate::vm::Nav::Back), Action::Answer(false));
        assert_eq!(state.press(Control::Hub), Action::None);
        // Recorded: the waiting row goes and the page says so.
        let paired = HubState {
            pairing: Pairing::Paired("deck".into()),
            ..hub(None)
        };
        state.update(FleetVm::default().with_paired(&["deck".into()]), paired);
        assert_eq!(state.focus, Control::Pair);
        assert_eq!(state.hub.pairing.line(), "Paired with deck");
        assert_eq!(state.list.rows[0].device, "deck");
        assert_eq!(state.list.rows[0].status, "Paired");
        assert_eq!(state.list.message, "");
    }

    #[test]
    fn share_says_what_is_shared_or_why_not_and_is_focusable_only_when_it_can_act() {
        let nothing = ShareRow::default();
        assert_eq!(nothing.line(), "No build to share yet: Prepare first");
        let state = FleetState::new(FleetVm::default(), hub(Some(nothing)));
        assert!(!state.controls().contains(&Control::Share));
        let on = ShareRow {
            on: true,
            version: Some("3.0.2".into()),
        };
        assert_eq!(on.line(), "Sharing 3.0.2 with paired devices");
        assert_eq!(on.button(), "Stop sharing");
        let mut state = FleetState::new(FleetVm::default(), hub(Some(on)));
        assert_eq!(state.press(Control::Share), Action::ToggleShare);
        // No share row (a Mac hub, or not a hub): no Share control.
        assert!(!FleetState::new(FleetVm::default(), hub(None))
            .controls()
            .contains(&Control::Share));
    }

    #[test]
    fn paired_devices_without_a_report_get_a_row_and_the_empty_list_says_so() {
        let here = record("Here", "3.0.2", "one", 10, 20);
        let vm = FleetVm::from_records(std::slice::from_ref(&here), Some(&here), 30)
            .with_paired(&["Here".into(), "deck".into()]);
        assert_eq!(vm.rows.len(), 2, "Here has its own row already");
        assert_eq!(vm.rows[1].device, "deck");
        assert_eq!(
            FleetVm::default().with_paired(&[]).message,
            "Only this device so far"
        );
        for control in Control::ALL {
            assert_eq!(Control::from_index(control.index()), Some(control));
        }
        assert_eq!(Control::from_index(8), None);
        assert_eq!(Pairing::Idle.line(), "");
        assert_eq!(
            Pairing::Searching.line(),
            "On the other device, choose Pull from a hub"
        );
    }
}
