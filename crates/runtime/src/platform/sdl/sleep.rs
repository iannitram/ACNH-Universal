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

/// Default delay between the test will-sleep and the test did-wake, in milliseconds.
const DEFAULT_TEST_WAKE_AFTER_MS: u64 = 10_000;

/// The test hook's timing: post will-sleep `sleep_at_ms` after install, did-wake
/// `wake_after_ms` after that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TestSleepHook {
    pub(crate) sleep_at_ms: u64,
    pub(crate) wake_after_ms: u64,
}

/// Reads `NX_TEST_SLEEP_AT_MS` and `NX_TEST_WAKE_AFTER_MS` (already fetched from the
/// environment). `Ok(None)` when the hook is off, `Err(line)` with the one log line when a value
/// is not a whole number of milliseconds (the hook is then ignored).
pub(crate) fn parse_test_hook(
    sleep_at: Option<&str>,
    wake_after: Option<&str>,
) -> Result<Option<TestSleepHook>, String> {
    let Some(sleep_at) = sleep_at else {
        return Ok(None);
    };
    let sleep_at_ms = sleep_at.trim().parse::<u64>().map_err(|_| {
        "platform: test sleep hook ignored: NX_TEST_SLEEP_AT_MS is not a number of milliseconds"
            .to_string()
    })?;
    let wake_after_ms = match wake_after {
        None => DEFAULT_TEST_WAKE_AFTER_MS,
        Some(v) => v.trim().parse::<u64>().map_err(|_| {
            "platform: test sleep hook ignored: NX_TEST_WAKE_AFTER_MS is not a number of milliseconds"
                .to_string()
        })?,
    };
    Ok(Some(TestSleepHook {
        sleep_at_ms,
        wake_after_ms,
    }))
}

/// The center `NSWorkspace` posts its sleep and wake notifications to.
#[cfg(target_os = "macos")]
fn workspace_center() -> Option<objc2::rc::Retained<objc2_foundation::NSNotificationCenter>> {
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};

    let class = AnyClass::get(c"NSWorkspace")?;
    // SAFETY: `sharedWorkspace` and `notificationCenter` take no arguments and return objects.
    unsafe {
        let workspace: Option<Retained<AnyObject>> = msg_send![class, sharedWorkspace];
        workspace.and_then(|w| msg_send![&*w, notificationCenter])
    }
}

/// Test only: starts the thread that posts the real will-sleep and did-wake notifications to the
/// workspace center, when `NX_TEST_SLEEP_AT_MS` is set. Unset, it does nothing, not even a log.
#[cfg(target_os = "macos")]
fn start_test_hook() {
    use objc2_foundation::NSString;
    use std::time::Duration;

    let sleep_at = std::env::var("NX_TEST_SLEEP_AT_MS").ok();
    let wake_after = std::env::var("NX_TEST_WAKE_AFTER_MS").ok();
    let hook = match parse_test_hook(sleep_at.as_deref(), wake_after.as_deref()) {
        Ok(Some(hook)) => hook,
        Ok(None) => return,
        Err(line) => {
            crate::ffi::host_log(&line);
            return;
        }
    };
    let spawned = std::thread::Builder::new()
        .name("test-sleep-hook".into())
        .spawn(move || {
            for (delay, name, line) in [
                (
                    hook.sleep_at_ms,
                    "NSWorkspaceWillSleepNotification",
                    "platform: test sleep hook: posting will-sleep",
                ),
                (
                    hook.wake_after_ms,
                    "NSWorkspaceDidWakeNotification",
                    "platform: test sleep hook: posting did-wake",
                ),
            ] {
                std::thread::sleep(Duration::from_millis(delay));
                let Some(center) = workspace_center() else {
                    return;
                };
                crate::ffi::host_log(line);
                // The observer's block runs on this thread, as a real will-sleep's does.
                // SAFETY: posting a named notification with no object.
                unsafe { center.postNotificationName_object(&NSString::from_str(name), None) };
            }
        });
    if spawned.is_err() {
        crate::ffi::host_log("platform: test sleep hook not started: no thread");
    }
}

/// Starts watching `NSWorkspace` for sleep and wake. The observers live for the process.
#[cfg(target_os = "macos")]
pub(crate) fn install() {
    use block2::RcBlock;
    use objc2_foundation::{NSNotification, NSString};
    use std::ptr::NonNull;

    let Some(center) = workspace_center() else {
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
    start_test_hook();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_absent_is_off() {
        assert_eq!(parse_test_hook(None, None), Ok(None));
        // A wake delay alone does not turn it on.
        assert_eq!(parse_test_hook(None, Some("5")), Ok(None));
    }

    #[test]
    fn hook_valid_numbers() {
        assert_eq!(
            parse_test_hook(Some("60000"), None),
            Ok(Some(TestSleepHook {
                sleep_at_ms: 60_000,
                wake_after_ms: 10_000
            }))
        );
        assert_eq!(
            parse_test_hook(Some(" 5 "), Some("250")),
            Ok(Some(TestSleepHook {
                sleep_at_ms: 5,
                wake_after_ms: 250
            }))
        );
    }

    #[test]
    fn hook_garbage_is_ignored_with_one_line() {
        for (a, w) in [
            (Some("soon"), None),
            (Some("-1"), None),
            (Some(""), None),
            (Some("100"), Some("later")),
        ] {
            let err = parse_test_hook(a, w).unwrap_err();
            assert!(err.starts_with("platform: test sleep hook ignored"));
            assert!(!err.contains('\n'));
        }
    }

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
