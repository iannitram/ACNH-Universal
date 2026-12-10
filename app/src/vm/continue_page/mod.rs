//! The Continue page view model: the island card, the one Play button, the conflict chooser and
//! the drift warning (SPEC.md M10, M11; docs/design/continue-screen.md). Plain Rust with no
//! window: a press may leave a `Request` for the driver (`crate::play::Session`), which runs it
//! and feeds the result back as `PlayEvent`s; `ui/continue.slint` draws `view()`.

use std::path::PathBuf;

use acnh_core::fleet::DeviceRecord;
use acnh_core::launch::{Keep, Played, RelayStatus, Sync};
use acnh_core::savecard::SaveCard;
use acnh_core::Result;

use crate::local_time::local_offset;

/// Current phase of save-relay synchronization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncStep {
    Pull,
    Backup,
    Push,
}

impl SyncStep {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pull => "Getting your island",
            Self::Backup => "Backing up your island",
            Self::Push => "Saving your island",
        }
    }
}

/// The mutually exclusive states the Continue page can be in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContinueState {
    NoIsland,
    Ready,
    RelayNewer,
    LocalNewer,
    Conflict,
    Held { device: String, since: String },
    Drift { newer_save_refused: bool },
    BuildMissing,
    RelayUnavailable,
    SyncOff,
    RelayError(String),
    CheckingStatus,
    Syncing(SyncStep),
    Playing,
    Saving,
    PlayerFailed { exit: i32, log_hint: String },
    PushFailed(String),
    Updating(String),
    UpdateFailed(String),
}

/// The single action shown on the main action button outside the conflict chooser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayAction {
    Play,
    Syncing,
    Playing,
    Saving,
    Retry,
    ResolveConflict,
    Prepare,
    Pull,
    Update,
}

impl PlayAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Play => "Play",
            Self::Syncing => "Syncing",
            Self::Playing => "Playing",
            Self::Saving => "Saving",
            Self::Retry => "Retry",
            Self::ResolveConflict => "Resolve conflict",
            Self::Prepare => "Prepare",
            Self::Pull => "Pull",
            Self::Update => "Update",
        }
    }

    pub fn is_disabled(self) -> bool {
        matches!(self, Self::Syncing | Self::Playing | Self::Saving)
    }
}

/// Side representing a save in the conflict view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    This,
    Relay,
}

impl Side {
    /// The answer the relay gets when this side is kept.
    pub fn keep(self) -> Keep {
        match self {
            Self::This => Keep::Local,
            Self::Relay => Keep::Server,
        }
    }
}

/// Phases of conflict resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictPhase {
    Pending,
    Choosing { focused: Side },
    Resolving { selected: Side },
    Failed { selected: Side, reason: String },
}

/// Full view state for an unresolved or resolving conflict between two cards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictView {
    pub this_card: SaveCard,
    pub relay_card: SaveCard,
    pub newer: Side,
    pub longer_play: Side,
    pub versions_differ: bool,
    pub phase: ConflictPhase,
}

impl ConflictView {
    pub fn new(this_card: SaveCard, relay_card: SaveCard) -> Self {
        let newer = if relay_card.saved_unix > this_card.saved_unix {
            Side::Relay
        } else {
            Side::This
        };
        let longer_play = if relay_card.play_seconds > this_card.play_seconds {
            Side::Relay
        } else {
            Side::This
        };
        let versions_differ = this_card.version != relay_card.version;
        Self {
            this_card,
            relay_card,
            newer,
            longer_play,
            versions_differ,
            phase: ConflictPhase::Pending,
        }
    }

    pub fn side_card(&self, side: Side) -> &SaveCard {
        match side {
            Side::This => &self.this_card,
            Side::Relay => &self.relay_card,
        }
    }

    /// "Newer" and "Longer play" in words for `side`, when the two cards are known to differ
    /// (a time or play time of 0 is not known); "" otherwise.
    fn badges(&self, side: Side) -> String {
        let differ = |a: u64, b: u64| a != b && a != 0 && b != 0;
        let (this, relay) = (&self.this_card, &self.relay_card);
        let mut words = Vec::new();
        if self.newer == side && differ(this.saved_unix, relay.saved_unix) {
            words.push("Newer");
        }
        if self.longer_play == side && differ(this.play_seconds, relay.play_seconds) {
            words.push("Longer play");
        }
        words.join(", ")
    }
}

/// Current navigation focus target on the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusTarget {
    Play,
    PlayAnyway,
    Keep(Side),
    Update,
    Back,
    Saves,
    Settings,
    Fleet,
    About,
}

/// The page buttons under Play, left to right.
const PAGE_ROW: [FocusTarget; 4] = [
    FocusTarget::Saves,
    FocusTarget::Settings,
    FocusTarget::Fleet,
    FocusTarget::About,
];

/// Which page the launcher shows: Continue, or one of the four pages its row opens
/// (`docs/design/continue-screen.md`, *Cross-cutting*). One value, so two pages are never open
/// at once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Continue,
    Saves,
    Settings,
    Fleet,
    About,
}

impl Page {
    /// The four pages in the order Next moves through them (the page row, left to right).
    const CYCLE: [Page; 4] = [Page::Saves, Page::Settings, Page::Fleet, Page::About];

    /// The page Next moves to: Saves, Settings, Fleet, About, then Saves again. Continue has
    /// no next page.
    pub fn next(self) -> Self {
        self.step(1)
    }

    /// The page Prev moves to: the other way round, About before Saves.
    pub fn prev(self) -> Self {
        self.step(Self::CYCLE.len() - 1)
    }

    fn step(self, by: usize) -> Self {
        match Self::CYCLE.iter().position(|page| *page == self) {
            Some(at) => Self::CYCLE[(at + by) % Self::CYCLE.len()],
            None => self,
        }
    }

    /// The Continue page button that opens this page; Back from it puts the focus there.
    pub fn button(self) -> Option<FocusTarget> {
        match self {
            Page::Continue => None,
            Page::Saves => Some(FocusTarget::Saves),
            Page::Settings => Some(FocusTarget::Settings),
            Page::Fleet => Some(FocusTarget::Fleet),
            Page::About => Some(FocusTarget::About),
        }
    }

    /// The page a Continue page button opens, if `target` is one.
    pub fn opened_by(target: FocusTarget) -> Option<Self> {
        Self::CYCLE
            .into_iter()
            .find(|page| page.button() == Some(target))
    }
}

/// What a press asks the driver to run; taken with `ContinuePageVm::take_request`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// `launch::play`: pull the island, run the game, push the island.
    Play,
    PlayAnyway,
    Status,
    /// One relay step on its own (`Pull` or `Push`): with `keep`, the player's answer to a
    /// conflict found at that step; without, a push tried again after the game has run.
    Sync {
        step: SyncStep,
        keep: Option<Keep>,
    },
    /// Prepare locally or pull from a paired hub.
    Build,
    /// Bring this device's build up to date (`update`).
    Update,
    /// Send the waiting push (this device's island the relay does not have yet), then check
    /// the status. Nothing starts the game: Retry and the open-time push both use it.
    Retry,
    /// Sync now from the Saves page: the status, then the waiting push, then the one pull or
    /// push the status calls for.
    SyncNow,
}

/// What a running job tells the page, in the order it happens.
// Events cross a channel infrequently; inline cards keep construction and matching simple.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayEvent {
    /// A relay step began.
    Step(SyncStep),
    /// The player was started; it runs until the next event.
    Playing,
    /// Both sides changed since the last sync, found at `step`. Nothing was touched and no
    /// answer was sent: the job has ended and the page asks the player. `server` and `local`
    /// are the relay's texts for the two sides (`launch::Sync::Conflict`).
    Conflict {
        step: SyncStep,
        server: SaveCard,
        local: SaveCard,
    },
    Held {
        device: String,
        since: String,
    },
    Status(Result<RelayStatus>),
    /// `launch::play` returned.
    Played(Result<Played>),
    /// A `Request::Sync` returned.
    Synced(Result<Sync>),
    /// A build stage began or a target was skipped.
    BuildProgress(String),
    /// A `Request::Update` returned.
    Updated(Result<()>),
}

/// One save card as the page draws it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CardLines {
    /// `"<device>, <date>"` in local time; the device alone when the time is not known.
    pub saved: String,
    /// `"<h> h <mm> min played"`.
    pub played: String,
    /// `"Version <name>"`.
    pub version: String,
    /// "Newer", "Longer play" or both, in words; "" for neither.
    pub badges: String,
}

/// Everything `ui/continue.slint` draws, as text and flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageView {
    /// The status line of the island card ("Up to date").
    pub status: String,
    /// The island card; `None` is the empty card.
    pub card: Option<CardLines>,
    /// The one line under the card: the conflict's note, an error, or the toast.
    pub message: String,
    /// The one Play button's text (its action, or the step while it runs); "" when the
    /// chooser or the drift warning holds the buttons instead.
    pub button: String,
    pub button_enabled: bool,
    /// This device's card and the relay's, while the chooser is open.
    pub chooser: Option<(CardLines, CardLines)>,
    /// False while the chosen island is being kept.
    pub keep_enabled: bool,
    /// The drift warning; "" for none.
    pub warning: String,
    pub play_anyway: bool,
    pub update_available: bool,
    pub held: bool,
    /// Back is drawn: the chooser or the drift warning is open and can be left.
    pub back: bool,
    pub pages_enabled: bool,
    /// The page shown: Continue, or Saves, Settings, Fleet or About over it (Back closes it).
    pub page: Page,
    /// The Saves page's relay line (off, last sync, waiting push, unavailable or error).
    pub saves_relay: String,
    /// Sync now is enabled on the Saves page.
    pub sync_now: bool,
    pub focus: FocusTarget,
}

/// The clock source for card and held times: a local UTC offset at an instant. Wrapped so the
/// view model can compare (it never does) without comparing function pointers.
#[derive(Clone, Copy)]
pub struct OffsetFn(pub fn(u64) -> i32);

impl Default for OffsetFn {
    fn default() -> Self {
        Self(local_offset)
    }
}

impl std::fmt::Debug for OffsetFn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OffsetFn")
    }
}

impl PartialEq for OffsetFn {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for OffsetFn {}

/// View-model for the Continue screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContinuePageVm {
    pub state: ContinueState,
    pub local_card: Option<SaveCard>,
    pub relay_card: Option<SaveCard>,
    pub play_action: Option<PlayAction>,
    pub conflict: Option<ConflictView>,
    pub focus: FocusTarget,
    /// The page shown: Continue, or one the page row opened (Prev/Next move between them).
    page: Page,
    pub last_error: Option<String>,
    pub status_message: Option<String>,
    pub warning_text: Option<String>,
    pub this_device: Option<DeviceRecord>,
    pub saved_by: Option<DeviceRecord>,
    /// True while no job waits on the answer to the conflict (one forced with `set_conflict`):
    /// a pick settles it in the view model at once. A conflict a job reports
    /// (`PlayEvent::Conflict`) sets it false: the pick leaves a `Request::Sync` with the
    /// `Keep`, and the relay's result settles it.
    pub auto_resolve: bool,
    /// The home folder, shortened to `~` in any reason shown (`prepare::redact`).
    pub home: PathBuf,
    /// The step the relay reported the conflict at.
    conflict_step: SyncStep,
    /// The local UTC offset at an instant, for card and held times; a test can fix it.
    offset: OffsetFn,
    /// A Retry or Sync now is running: its transfer reports go to the page, and the status it
    /// ends with decides the page.
    status_job: bool,
    request: Option<Request>,
    build_request: Request,
    build_configured: bool,
    /// The line under the card while the build is missing: the "Prepare again" note for a
    /// game folder built on a newer CPU (`a150deb`), else nothing.
    build_note: Option<String>,
}

mod helpers;
mod input;
mod state;
mod sync;
mod view;

#[cfg(test)]
mod test_support;
