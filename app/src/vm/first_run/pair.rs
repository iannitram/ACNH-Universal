//! Six-digit mutual hub pairing state for [`FirstRunVm`] (`Step::Pair` and standalone
//! `open_pairing` overlays from Fleet and Settings).
//!
//! Keeps pairing code confirmation, mismatch/expiry retry, and standalone `PairExit` transitions
//! pure while emitting [`Request::Pair`], [`Request::PairAnswer`], and [`Request::Pull`] values
//! for the background worker.

use super::{FirstRunVm, PairExit, PairFailed, PairStatus, Request, Step};

impl FirstRunVm {
    /// The device side of pairing on its own, for a page to open over itself: it starts at
    /// Find hub (with Enter address and Pair as in the first run) and ends with `PairExit`.
    pub fn open_pairing(&mut self) {
        self.pair_only = true;
        self.pair_exit = None;
        self.hubs.clear();
        self.endpoint = None;
        self.pending_endpoint = None;
        self.hub_name.clear();
        self.code.clear();
        self.pair_live = false;
        self.pair_accepted = false;
        self.pulling = false;
        self.go(Step::FindHub);
        self.request(Request::Discover);
    }

    /// How the pairing opened by `open_pairing` ended, once: the page that opened it closes it.
    pub fn take_pair_exit(&mut self) -> Option<PairExit> {
        let exit = self.pair_exit.take();
        if exit.is_some() {
            self.pair_only = false;
            self.busy = false;
        }
        exit
    }

    /// Starts a pairing attempt with the chosen hub: the digits come back from it.
    pub(super) fn start_pair(&mut self) {
        self.code.clear();
        self.pair_status = PairStatus::Waiting;
        self.pair_accepted = false;
        self.pair_live = true;
        self.message.clear();
        if let Some(endpoint) = self.endpoint {
            self.request(Request::Pair(endpoint, self.hub_name.clone()));
        }
    }

    /// Back while pairing: the attempt is told (it writes nothing), and the page goes back.
    pub fn cancel_pair(&mut self) {
        self.busy = false;
        self.back();
    }

    /// Handle an option press on [`Step::Pair`] (`Codes match`, `Retry`, or `Back`).
    pub(super) fn activate_pair(&mut self, index: usize) {
        if index + 1 == self.options().len() {
            self.back();
            return;
        }
        match self.pair_status {
            PairStatus::Waiting if !self.code.is_empty() => {
                self.pair_accepted = true;
                self.request(Request::PairAnswer(true));
            }
            PairStatus::Mismatch | PairStatus::Expired => self.start_pair(),
            _ => {}
        }
    }

    /// Store the six verification digits received from the hub and place focus on `Codes match`.
    pub(super) fn on_pair_digits(&mut self, digits: String) {
        self.code = digits;
        self.pair_status = PairStatus::Waiting;
        self.pair_accepted = false;
        self.focus = 0;
    }

    /// Transition after the worker reports the pairing outcome: close standalone pairing with
    /// [`PairExit::Paired`], kick off [`Request::Pull`] during first-run setup, or display the
    /// mismatch/timeout retry message.
    pub(super) fn on_paired(&mut self, result: Result<(), PairFailed>) {
        match result {
            Ok(()) if self.pair_only => {
                self.pair_status = PairStatus::Matched;
                self.pair_live = false;
                self.message.clear();
                self.pair_exit = Some(PairExit::Paired(self.hub_name.clone()));
            }
            Ok(()) => {
                self.pair_status = PairStatus::Matched;
                self.pair_live = false;
                self.message.clear();
                if let Some(endpoint) = self.endpoint {
                    self.pulling = true;
                    self.go(Step::GetBuild);
                    self.request(Request::Pull(endpoint, self.hub_name.clone()));
                }
            }
            Err(failed) => {
                self.pair_live = false;
                self.pair_accepted = false;
                let (status, message) = match failed {
                    PairFailed::Mismatch => (
                        PairStatus::Mismatch,
                        "Nothing was saved. Retry to show new digits on both screens.".to_owned(),
                    ),
                    PairFailed::Expired => (
                        PairStatus::Expired,
                        "Both screens need Codes match within two minutes. Retry to show new digits."
                            .to_owned(),
                    ),
                    PairFailed::Other(reason) => (PairStatus::Mismatch, reason),
                };
                self.pair_status = status;
                self.message = message;
                self.go(Step::Pair);
            }
        }
    }
}
