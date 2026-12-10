//! Manual hub IP and port entry state for [`FirstRunVm`] (`Step::EnterAddress`).
//!
//! Keeps text-entry caret movement, controller keypad activation, and home-network/tailnet IP
//! validation pure so unit tests can exercise address entry without Slint or sockets.

use super::{FirstRunVm, Request, Step};
use std::net::SocketAddr;

/// Ordered characters on the 6-column controller keypad for IPv4, IPv6, and port entry.
pub(super) const ADDRESS_KEYS: &str = "0123456789abcdef.:";

impl FirstRunVm {
    /// Render `text` with a `|` caret marker at byte index `at` when `show` is active.
    pub(super) fn with_caret(text: &str, at: usize, show: bool) -> String {
        let mut text = text.to_owned();
        if show {
            text.insert(at.min(text.len()), '|');
        }
        text
    }

    /// Insert one typed or keypad character at the active host or port caret.
    pub fn insert_address(&mut self, c: char) {
        if self.busy || self.step != Step::EnterAddress {
            return;
        }
        if self.address_unreachable {
            self.edit_address();
        }
        if self.editing_port {
            if c.is_ascii_digit() && self.port.len() < 5 {
                self.port.insert(self.port_caret, c);
                self.port_caret += 1;
            }
        } else if (c.is_ascii_hexdigit() || matches!(c, '.' | ':')) && self.host.len() < 45 {
            self.host.insert(self.host_caret, c);
            self.host_caret += 1;
        }
        self.message.clear();
    }

    /// Delete the character immediately before the active host or port caret.
    pub fn delete_address(&mut self) {
        if self.address_unreachable {
            self.edit_address();
        }
        let (text, caret) = if self.editing_port {
            (&mut self.port, &mut self.port_caret)
        } else {
            (&mut self.host, &mut self.host_caret)
        };
        if *caret > 0 {
            *caret -= 1;
            text.remove(*caret);
        }
        self.message.clear();
    }

    /// Leave the unreachable-endpoint prompt and reopen the keypad with the typed address kept.
    pub(super) fn edit_address(&mut self) {
        self.address_unreachable = false;
        self.message.clear();
        self.focus = 0;
    }

    /// Validate that the typed host and port form a non-zero home-network or tailnet socket
    /// address, then emit [`Request::Connect`].
    pub(super) fn connect_address(&mut self) {
        match (self.host.parse(), self.port.parse::<u16>()) {
            (Ok(ip), Ok(port)) if port != 0 && acnh_core::hub::is_home_network(ip) => {
                let endpoint = SocketAddr::new(ip, port);
                self.pending_endpoint = Some(endpoint);
                self.request(Request::Connect(endpoint));
            }
            _ => self.message = "Enter a valid home-network or tailnet IP and port.".into(),
        }
    }

    /// Handle an option press while on [`Step::EnterAddress`] (either the unreachable menu or the
    /// 24-cell keypad and action strip).
    pub(super) fn activate_address(&mut self, index: usize) {
        if self.address_unreachable {
            match index {
                0 => self.connect_address(),
                1 => self.edit_address(),
                _ => self.back(),
            }
            return;
        }
        match index {
            0..=17 => {
                if let Some(c) = ADDRESS_KEYS.chars().nth(index) {
                    self.insert_address(c);
                }
            }
            18 => self.delete_address(),
            19 => {
                if self.editing_port {
                    self.port_caret = self.port_caret.saturating_sub(1);
                } else {
                    self.host_caret = self.host_caret.saturating_sub(1);
                }
            }
            20 => {
                if self.editing_port {
                    self.port_caret = (self.port_caret + 1).min(self.port.len());
                } else {
                    self.host_caret = (self.host_caret + 1).min(self.host.len());
                }
            }
            21 => self.editing_port = !self.editing_port,
            22 => self.connect_address(),
            _ => self.go(self.address_return.clone()),
        }
    }
}
