/// Handoff-only record of the keyboard modes a pane's app requested, so an
/// update handoff can replay the full Kitty keyboard stack into the new server.
/// It is never consulted for live input: libghostty owns keyboard state and
/// encoding. Remove once handoff restores panes from libghostty snapshots.
#[derive(Debug, Clone, Default)]
pub(crate) struct KittyKeyboardTracker {
    pending: Vec<u8>,
    stack: Vec<u16>,
    flags: u16,
    modify_other_keys_level: u8,
}

impl KittyKeyboardTracker {
    pub(crate) fn is_idle(&self) -> bool {
        self.pending.is_empty()
    }

    pub(crate) fn observe(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut start = 0usize;
        if !self.pending.is_empty() {
            let need = 64usize.saturating_sub(self.pending.len()).min(bytes.len());
            let mut scratch = [0u8; 64];
            let pending_len = self.pending.len();
            scratch[..pending_len].copy_from_slice(&self.pending);
            scratch[pending_len..pending_len + need].copy_from_slice(&bytes[..need]);
            let total = pending_len + need;
            self.pending.clear();
            let consumed = self.observe_one_pending(&scratch[..total]);
            if consumed == 0 {
                if total < 64 {
                    self.pending.extend_from_slice(&scratch[..total]);
                    return;
                }
                start = need;
            } else {
                start = consumed.saturating_sub(pending_len);
            }
        }
        self.observe_slice(&bytes[start..]);
    }

    fn observe_one_pending(&mut self, bytes: &[u8]) -> usize {
        if bytes.is_empty() || bytes[0] != 0x1b {
            return 1;
        }
        if bytes.len() < 2 {
            return 0;
        }
        if bytes[1] == b'c' {
            self.stack.clear();
            self.flags = 0;
            self.modify_other_keys_level = 0;
            return 2;
        }
        if bytes[1] != b'[' {
            return 1;
        }
        let mut end = 2;
        while end < bytes.len() && !(0x40..=0x7e).contains(&bytes[end]) && bytes[end] != 0x1b {
            end += 1;
        }
        if end >= bytes.len() {
            return 0;
        }
        if bytes[end] == 0x1b {
            return end;
        }
        self.dispatch_csi(&bytes[2..end], bytes[end]);
        end + 1
    }

    fn observe_slice(&mut self, bytes: &[u8]) {
        let mut index = 0;
        while index < bytes.len() {
            let Some(rel) = bytes[index..].iter().position(|&b| b == 0x1b) else {
                break;
            };
            index += rel;
            if index + 1 >= bytes.len() {
                self.store_pending(&bytes[index..]);
                break;
            }
            if bytes[index + 1] == b'c' {
                self.stack.clear();
                self.flags = 0;
                self.modify_other_keys_level = 0;
            }
            if bytes[index + 1] != b'[' {
                index += 1;
                continue;
            }

            let mut end = index + 2;
            while end < bytes.len() && !(0x40..=0x7e).contains(&bytes[end]) && bytes[end] != 0x1b {
                end += 1;
            }
            if end >= bytes.len() {
                self.store_pending(&bytes[index..]);
                break;
            }
            if bytes[end] == 0x1b {
                index = end;
                continue;
            }

            self.dispatch_csi(&bytes[index + 2..end], bytes[end]);
            index = end + 1;
        }
    }

    fn dispatch_csi(&mut self, params: &[u8], final_byte: u8) {
        match final_byte {
            b'u' => self.observe_csi_u(params),
            b'm' => self.observe_modify_other_keys(params),
            b'n' if params.strip_prefix(b">").is_some_and(|params| {
                !params.contains(&b';') && parse_kitty_keyboard_flags(params) == 4
            }) =>
            {
                self.modify_other_keys_level = 0;
            }
            _ => {}
        }
    }

    #[cfg(test)]
    pub(crate) fn modify_other_keys_level(&self) -> u8 {
        self.modify_other_keys_level
    }

    fn observe_modify_other_keys(&mut self, params: &[u8]) {
        let Some(params) = params.strip_prefix(b">") else {
            return;
        };
        if params.is_empty() {
            self.modify_other_keys_level = 0;
            return;
        }

        let mut parts = params.split(|byte| *byte == b';');
        let resource = parts.next().unwrap_or_default();
        let value = parts.next();
        if parts.next().is_some() {
            return;
        }
        if parse_kitty_keyboard_flags(resource) == 4 {
            self.modify_other_keys_level =
                value.map(parse_kitty_keyboard_flags).unwrap_or(0).min(2) as u8;
        }
    }

    fn store_pending(&mut self, bytes: &[u8]) {
        self.pending.clear();
        if bytes.len() < 64 {
            self.pending.extend_from_slice(bytes);
        }
    }

    fn observe_csi_u(&mut self, params: &[u8]) {
        let Some((&kind, rest)) = params.split_first() else {
            return;
        };
        match kind {
            b'>' => {
                let flags = parse_kitty_keyboard_flags(rest);
                self.stack.push(self.flags);
                self.flags = flags;
            }
            b'=' => {
                self.flags = parse_kitty_keyboard_flags(rest);
            }
            b'<' => {
                let count = parse_kitty_keyboard_flags(rest).max(1);
                for _ in 0..count {
                    self.flags = self.stack.pop().unwrap_or(0);
                }
            }
            _ => {}
        }
    }

    #[cfg(unix)]
    pub(crate) fn replay_ansi(&self) -> Option<String> {
        let mut ansi = String::new();
        if self.stack.is_empty() {
            if self.flags != 0 {
                ansi.push_str(&format!("\x1b[={}u", self.flags));
            }
        } else {
            let baseline = self.stack[0];
            if baseline != 0 {
                ansi.push_str(&format!("\x1b[={baseline}u"));
            }
            for flags in self.stack.iter().skip(1).copied().chain([self.flags]) {
                ansi.push_str(&format!("\x1b[>{flags}u"));
            }
        }
        if self.modify_other_keys_level > 0 {
            ansi.push_str(&format!("\x1b[>4;{}m", self.modify_other_keys_level));
        }
        (!ansi.is_empty()).then_some(ansi)
    }
}

fn parse_kitty_keyboard_flags(bytes: &[u8]) -> u16 {
    let first_param = bytes.split(|byte| *byte == b';').next().unwrap_or_default();
    std::str::from_utf8(first_param)
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffers_split_csi_sequences() {
        let mut tracker = KittyKeyboardTracker::default();

        tracker.observe(b"\x1b[>1u\x1b[>4;");
        tracker.observe(b"01m\x1b[>5u\x1b[<");
        tracker.observe(b"u");

        assert_eq!(tracker.flags, 1);
        assert_eq!(tracker.stack, vec![0]);
        assert_eq!(tracker.modify_other_keys_level(), 1);
        tracker.observe(b"\x1b[>1m");
        assert_eq!(tracker.modify_other_keys_level(), 1);
        tracker.observe(b"\x1b[>04n");
        assert_eq!(tracker.modify_other_keys_level(), 0);
    }

    #[test]
    fn ris_clears_kitty_flags_stack_and_modify_other_keys() {
        let mut tracker = KittyKeyboardTracker::default();
        tracker.observe(b"\x1b[>1u\x1b[>5u\x1b[>4;2m\x1bc");

        assert_eq!(tracker.flags, 0);
        assert!(tracker.stack.is_empty());
        assert_eq!(tracker.modify_other_keys_level(), 0);
        #[cfg(unix)]
        assert_eq!(tracker.replay_ansi(), None);
    }

    #[test]
    fn tracks_and_replays_exact_modify_other_keys_level() {
        let mut tracker = KittyKeyboardTracker::default();

        tracker.observe(b"\x1b[>4;1m");
        assert_eq!(tracker.modify_other_keys_level(), 1);
        #[cfg(unix)]
        assert_eq!(tracker.replay_ansi().as_deref(), Some("\x1b[>4;1m"));

        tracker.observe(b"\x1b[>4;2m");
        assert_eq!(tracker.modify_other_keys_level(), 2);
        tracker.observe(b"\x1b[>4;0m");
        assert_eq!(tracker.modify_other_keys_level(), 0);
    }

    #[test]
    fn modify_other_keys_disable_clears_state_across_chunks() {
        for level in [1, 2] {
            for sequence in [b"\x1b[>4n".as_slice(), b"\x1b[>04n".as_slice()] {
                for split in 0..=sequence.len() {
                    let mut tracker = KittyKeyboardTracker::default();
                    tracker.observe(b"\x1b[>5u");
                    tracker.observe(format!("\x1b[>4;{level}m").as_bytes());
                    tracker.observe(b"\x1b[4n\x1b[>1n\x1b[>4;2n");
                    assert_eq!(tracker.modify_other_keys_level(), level);

                    tracker.observe(&sequence[..split]);
                    tracker.observe(&sequence[split..]);

                    assert_eq!(
                        tracker.modify_other_keys_level(),
                        0,
                        "mode {level}, sequence {sequence:?}, split {split}"
                    );
                    assert_eq!(tracker.flags, 5);
                    assert_eq!(tracker.stack, vec![0]);
                    #[cfg(unix)]
                    assert_eq!(tracker.replay_ansi().as_deref(), Some("\x1b[>5u"));
                }
            }
        }
    }

    #[test]
    fn split_malformed_csi_does_not_swallow_embedded_escape() {
        let mut tracker = KittyKeyboardTracker::default();
        let mut partial = Vec::from(&b"\x1b["[..]);
        partial.resize(50, b'0');
        tracker.observe(&partial);
        tracker.observe(b"1234567890\x1b[>1u");
        assert_eq!(tracker.flags, 1);

        let mut boundary = Vec::from(&b"\x1b[>"[..]);
        boundary.resize(63, b'0');
        tracker.observe(&boundary);
        tracker.observe(b"1u\x1b[>2u");
        assert_eq!(tracker.flags, 2);
    }
}
