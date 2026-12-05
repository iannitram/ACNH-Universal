//! Sleep and wake of the Mac (issue #477).
//!
//! A Mac that sleeps with a game open can wake with no sound or a stuck picture, and SDL3 only
//! reports background events on mobile. On macOS an `NSWorkspace` observer reports the two
//! notifications; [`SleepState`] decides what each one means and [`handle`] does it: the audio
//! stream is paused before the sleep and resumed on the wake, and a line is logged on each side
//! so a device run can see them.
//!
//! The display needs no assertion of ours: SDL3 disables the screensaver by default
//! (`SDL_HINT_VIDEO_ALLOW_SCREENSAVER` is "0") and on macOS holds an IOKit
//! `PreventUserIdleDisplaySleep` power assertion for as long as it is disabled, and the host
//! never turns it back on. The state logic here is plain and tested on every platform; only
//! [`install`] is macOS code.

// Off the Mac nothing posts the events: only the state type and its tests are built there.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::sync::Mutex;

/// What the system told us.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SleepEvent {
    WillSleep,
    DidWake,
}

/// What the host does about an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SleepAction {
    /// Log, then pause the audio stream.
    PauseAudio,
    /// Log, then resume the audio stream.
    ResumeAudio,
}

/// Whether the machine is asleep, as far as the host has been told.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SleepState {
    asleep: bool,
}

impl SleepState {
    /// The action for `event`, and the state moves with it. A repeated sleep, or a wake the host
    /// never saw the sleep for, does nothing (the audio is not touched twice).
    pub(crate) fn on_event(&mut self, event: SleepEvent) -> Option<SleepAction> {
        match (event, self.asleep) {
            (SleepEvent::WillSleep, false) => {
                self.asleep = true;
                Some(SleepAction::PauseAudio)
            }
            (SleepEvent::DidWake, true) => {
                self.asleep = false;
                Some(SleepAction::ResumeAudio)
            }
            _ => None,
        }
    }
}

static STATE: Mutex<SleepState> = Mutex::new(SleepState { asleep: false });

/// Applies `event` to the process's state and does the action.
pub(crate) fn handle(event: SleepEvent) {
    let action = STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .on_event(event);
    match action {
        Some(SleepAction::PauseAudio) => {
            crate::ffi::host_log("platform: the Mac is going to sleep: audio paused");
            super::audio::acnh_platform_audio_pause(true);
        }
        Some(SleepAction::ResumeAudio) => {
            super::audio::acnh_platform_audio_pause(false);
            crate::ffi::host_log("platform: the Mac woke: audio resumed");
        }
        None => {}
    }
}

/// Starts watching `NSWorkspace` for sleep and wake. The observers live for the process.
#[cfg(target_os = "macos")]
pub(crate) fn install() {
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::{NSNotification, NSNotificationCenter, NSString};
    use std::ptr::NonNull;

    let Some(class) = AnyClass::get(c"NSWorkspace") else {
        crate::ffi::host_log("platform: sleep and wake not watched: no NSWorkspace");
        return;
    };
    // SAFETY: `sharedWorkspace` and `notificationCenter` take no arguments and return objects.
    let center: Option<Retained<NSNotificationCenter>> = unsafe {
        let workspace: Option<Retained<AnyObject>> = msg_send![class, sharedWorkspace];
        workspace.and_then(|w| msg_send![&*w, notificationCenter])
    };
    let Some(center) = center else {
        crate::ffi::host_log("platform: sleep and wake not watched: no workspace center");
        return;
    };
    for (name, event) in [
        ("NSWorkspaceWillSleepNotification", SleepEvent::WillSleep),
        ("NSWorkspaceDidWakeNotification", SleepEvent::DidWake),
    ] {
        let block = RcBlock::new(move |_: NonNull<NSNotification>| handle(event));
        let name = NSString::from_str(name);
        // SAFETY: the block is `Fn` and `'static`; no queue means it runs on the posting thread,
        // which is what a will-sleep needs (the pause is done before the machine sleeps).
        let observer = unsafe {
            center.addObserverForName_object_queue_usingBlock(Some(&name), None, None, &block)
        };
        // The observer stays registered for the process.
        std::mem::forget(observer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_pauses_and_wake_resumes() {
        let mut s = SleepState::default();
        assert_eq!(
            s.on_event(SleepEvent::WillSleep),
            Some(SleepAction::PauseAudio)
        );
        assert_eq!(
            s.on_event(SleepEvent::DidWake),
            Some(SleepAction::ResumeAudio)
        );
    }

    #[test]
    fn repeats_do_nothing() {
        let mut s = SleepState::default();
        assert_eq!(s.on_event(SleepEvent::DidWake), None);
        assert_eq!(
            s.on_event(SleepEvent::WillSleep),
            Some(SleepAction::PauseAudio)
        );
        assert_eq!(s.on_event(SleepEvent::WillSleep), None);
        assert_eq!(
            s.on_event(SleepEvent::DidWake),
            Some(SleepAction::ResumeAudio)
        );
        assert_eq!(s.on_event(SleepEvent::DidWake), None);
    }

    #[test]
    fn a_second_sleep_after_a_wake_pauses_again() {
        let mut s = SleepState::default();
        s.on_event(SleepEvent::WillSleep);
        s.on_event(SleepEvent::DidWake);
        assert_eq!(
            s.on_event(SleepEvent::WillSleep),
            Some(SleepAction::PauseAudio)
        );
    }
}
