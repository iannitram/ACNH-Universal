//! View state kept separate from Slint so page behavior can be tested headlessly.

pub mod about;
pub mod continue_page;
pub mod first_run;
pub mod fleet;
pub mod hints;
pub mod layout;
pub mod relay_setup;
pub mod saves;
pub mod settings;
pub mod text_entry;
pub use about::AboutVm;
pub use continue_page::ContinuePageVm;

/// The input device whose hints the launcher currently displays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum InputDevice {
    #[default]
    Keyboard = 0,
    Touch = 1,
    Generic = 2,
    Xbox = 3,
    PlayStation = 4,
    Switch = 5,
    SteamDeck = 6,
}

/// Navigation actions shared by keyboard and gamepad input (docs/design/continue-screen.md,
/// "Controller map").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Up,
    Down,
    Left,
    Right,
    Accept,
    Back,
    Menu,
    Prev,
    Next,
    Quit,
}

/// A fresh folder under the system temp dir for one test; the test removes it when done.
#[cfg(test)]
pub(crate) fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("acnh-app-{name}-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    dir
}

#[cfg(test)]
mod tests {
    use super::Nav;

    #[test]
    fn visible_page_controls_are_reachable_with_navigation() {
        use super::continue_page::{ContinuePageVm, FocusTarget};
        use super::first_run::{FirstRunVm, Step};
        use super::settings::SettingsFocus;

        let mut page = ContinuePageVm::new(None, None);
        page.handle(Nav::Down);
        assert_eq!(page.focus(), FocusTarget::Saves);
        page.handle(Nav::Accept);
        assert!(page.saves_open());
        let backups: Vec<String> = (1..=5).map(|day| format!("2026010{day}-000000")).collect();
        let mut saves = super::saves::SavesCursor::default();
        saves.nav(&backups, Nav::Up);
        assert_eq!(saves.row, Some(2));
        assert_eq!(
            saves.nav(&backups, Nav::Back),
            super::saves::SavesStep::Close
        );
        page.handle(Nav::Back);
        assert!(!page.saves_open());
        for (nav, target) in [
            (Nav::Right, FocusTarget::Settings),
            (Nav::Right, FocusTarget::Fleet),
            (Nav::Right, FocusTarget::About),
        ] {
            page.handle(nav);
            assert_eq!(page.focus(), target);
        }
        page.handle(Nav::Accept);
        assert!(page.about_open());
        // Prev/Next reach every page from any page.
        for nav in [Nav::Next, Nav::Next, Nav::Next, Nav::Next] {
            page.handle(nav);
        }
        assert!(page.about_open());
        page.handle(Nav::Prev);
        assert!(page.fleet_open());
        page.handle(Nav::Next);
        page.handle(Nav::Back);
        assert!(!page.about_open());
        assert_eq!(page.focus(), FocusTarget::About);

        // Fleet: on a hub with a build to share and more devices than fit, then with a device
        // waiting to pair, then on a device that cannot be a hub. Down walks every control on
        // screen and Accept presses the focused one.
        {
            use super::fleet::{Action, Control, FleetState, FleetVm, HubRole, HubState, ShareRow};
            let paired: Vec<String> = (1..=5).map(|n| format!("device-{n}")).collect();
            let list = FleetVm::from_records(&[], None, 0).with_paired(&paired);
            let hub = HubState {
                available: true,
                share: Some(ShareRow {
                    on: false,
                    version: Some("3.0.2".into()),
                }),
                ..HubState::default()
            };
            let waiting = HubState {
                role: HubRole::Pairing {
                    device: "deck".into(),
                    digits: "123456".into(),
                },
                ..hub.clone()
            };
            let cases = [
                (
                    hub.clone(),
                    vec![
                        (Control::Pair, Action::PairDevice),
                        (Control::Hub, Action::ToggleHub),
                        (Control::Share, Action::ToggleShare),
                        (Control::Next, Action::None),
                        (Control::Back, Action::Close),
                    ],
                ),
                (
                    waiting,
                    vec![
                        (Control::CodesMatch, Action::Answer(true)),
                        (Control::NotMine, Action::Answer(false)),
                        (Control::Next, Action::None),
                        (Control::Back, Action::Close),
                    ],
                ),
                (
                    HubState::default(),
                    vec![
                        (Control::Pair, Action::PairDevice),
                        (Control::Next, Action::None),
                        (Control::Back, Action::Close),
                    ],
                ),
            ];
            for (hub, expected) in cases {
                let state = FleetState::new(list.clone(), hub);
                let controls: Vec<Control> = expected.iter().map(|(c, _)| *c).collect();
                assert_eq!(state.controls(), controls);
                for (steps, (control, action)) in expected.iter().enumerate() {
                    let mut state = state.clone();
                    for _ in 0..steps {
                        state.handle(Nav::Down);
                    }
                    assert_eq!(state.focus, *control);
                    assert_eq!(state.handle(Nav::Accept), *action, "{control:?}");
                }
            }
            // Next showed the next device; Previous is then on screen and reachable.
            let mut state = FleetState::new(list, hub);
            for _ in 0..3 {
                state.handle(Nav::Down);
            }
            state.handle(Nav::Accept);
            assert_eq!(state.offset, 1);
            assert!(state.controls().contains(&Control::Previous));
            state.handle(Nav::Up);
            assert_eq!(state.focus, Control::Previous);
            state.handle(Nav::Accept);
            assert_eq!(state.offset, 0);
            assert_eq!(
                state.handle(Nav::Next),
                Action::None,
                "Prev/Next switch pages"
            );
            assert_eq!(state.handle(Nav::Back), Action::Close);
        }

        let mut first = FirstRunVm::new(std::path::PathBuf::new());
        for step in [
            Step::Welcome,
            Step::FindGame,
            Step::PickFolder,
            Step::FindHub,
            Step::NoHubFound,
            Step::EnterAddress,
            Step::Pair,
            Step::DeviceAndSteam,
            Step::ChooseProfile,
            Step::SteamFailed(String::new()),
        ] {
            first.step = step;
            first.focus = 0;
            let count = first.options().len();
            for expected in 1..count {
                first.handle(Nav::Right);
                assert_eq!(first.focus, expected);
            }
            first.handle(Nav::Left);
            assert_eq!(first.focus, count.saturating_sub(2));
        }

        // The save sync step in each phase, an open keyboard included, through the one focus
        // accessor the page draws from: Right reaches every choice or key in turn, and Back
        // always leaves the step.
        use super::relay_setup::{Event as RelayEvent, Prompt};
        let at_relay = || {
            let mut vm = FirstRunVm::new(std::path::PathBuf::new());
            vm.relay_available = true;
            vm.step = Step::GetBuild;
            vm.event(super::first_run::Event::Finished(Ok(())));
            assert_eq!(vm.step, Step::Relay);
            vm
        };
        let prompt = Prompt {
            url: "https://example.test".into(),
            code: None,
            needs_code: true,
            browser: false,
        };
        type Make = Box<dyn Fn() -> FirstRunVm>;
        let phases: Vec<(&str, Make)> = vec![
            ("choose", Box::new(at_relay)),
            (
                "form",
                Box::new(move || {
                    let mut vm = at_relay();
                    vm.handle(Nav::Accept);
                    vm
                }),
            ),
            (
                "keyboard",
                Box::new(move || {
                    let mut vm = at_relay();
                    vm.handle(Nav::Accept);
                    vm.handle(Nav::Accept);
                    assert!(vm.keypad_open());
                    vm
                }),
            ),
            (
                "waiting",
                Box::new({
                    let prompt = prompt.clone();
                    move || {
                        let mut vm = at_relay();
                        vm.activate(2);
                        vm.relay.take_request();
                        vm.relay
                            .event(RelayEvent::SignInStarted(Ok(prompt.clone())));
                        vm
                    }
                }),
            ),
            (
                "failed",
                Box::new(move || {
                    let mut vm = at_relay();
                    vm.activate(1);
                    vm.relay.take_request();
                    vm.relay.event(RelayEvent::SignInStarted(Err("no".into())));
                    vm
                }),
            ),
        ];
        for (name, make) in &phases {
            let mut vm = make();
            let count = vm.options().len();
            assert!(count > 0, "{name}");
            for _ in 0..count {
                vm.handle(Nav::Left);
            }
            assert_eq!(vm.focus_index(), 0, "{name}");
            for expected in 1..count {
                vm.handle(Nav::Right);
                assert_eq!(vm.focus_index(), expected, "{name}");
            }
            let mut vm = make();
            for _ in 0..3 {
                vm.handle(Nav::Back);
                if vm.step != Step::Relay {
                    break;
                }
            }
            assert_eq!(vm.step, Step::FindGame, "{name}: Back must leave");
        }

        // Settings with each set of save sync rows, in a window and full screen, with and
        // without Add to Steam, a paired hub and the hub autostart row: Down visits every row
        // in the brief's order, ending on Back, and Up returns to the first.
        use super::layout::WindowMode;
        use super::settings::{move_in, settings_rows, LinkRows, RelayRows};
        let all_links = (0..8).map(|bits| LinkRows {
            steam: bits & 1 != 0,
            hub_paired: bits & 2 != 0,
            hub_capable: bits & 4 != 0,
        });
        for (relay, mode, links) in [
            RelayRows::Hidden,
            RelayRows::SignIn,
            RelayRows::SignInAndOff,
        ]
        .into_iter()
        .flat_map(|relay| [(relay, WindowMode::Window), (relay, WindowMode::FullScreen)])
        .flat_map(|(relay, mode)| all_links.clone().map(move |links| (relay, mode, links)))
        {
            let rows = settings_rows(relay, mode, links);
            {
                use SettingsFocus::*;
                let mut expected = vec![Profile, Resolution, FrameCap, Ptbr, Speedfix, TextSize];
                if mode == WindowMode::Window {
                    expected.push(DataFolder);
                }
                if links.steam {
                    expected.push(Steam);
                }
                expected.push(HubPair);
                if links.hub_paired {
                    expected.push(HubForget);
                }
                if links.hub_capable {
                    expected.push(HubAutostart);
                }
                match relay {
                    RelayRows::Hidden => {}
                    RelayRows::SignIn => expected.push(RelaySignIn),
                    RelayRows::SignInAndOff => expected.extend([RelaySignIn, RelayOff]),
                }
                expected.push(Back);
                assert_eq!(rows, expected, "{relay:?} {mode:?} {links:?}");
            }
            let mut at = rows[0];
            let mut seen = vec![at];
            for _ in 0..rows.len() {
                at = move_in(&rows, at, Nav::Down);
                if seen.last() != Some(&at) {
                    seen.push(at);
                }
            }
            assert_eq!(seen, rows);
            assert_eq!(*rows.last().unwrap(), SettingsFocus::Back);
            // Accept on each Steam and hub row does that row's action.
            for row in &rows {
                use super::settings::LinkAction;
                let expected = match row {
                    SettingsFocus::Steam => Some(LinkAction::AddToSteam),
                    SettingsFocus::HubPair => Some(LinkAction::OpenPairing),
                    SettingsFocus::HubForget => Some(LinkAction::ForgetHub),
                    SettingsFocus::HubAutostart => Some(LinkAction::ToggleAutostart),
                    _ => None,
                };
                assert_eq!(row.link_action(), expected, "{row:?}");
            }
            for _ in 0..rows.len() {
                at = move_in(&rows, at, Nav::Up);
            }
            assert_eq!(at, rows[0]);
        }
    }
}
