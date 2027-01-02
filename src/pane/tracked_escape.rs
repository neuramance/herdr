#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TrackedStart {
    pub(super) escape: usize,
    pub(super) escape_or_c1: usize,
}

pub(super) fn tracked_start(bytes: &[u8]) -> TrackedStart {
    let escape = first_tracked_escape(bytes);
    let escape_or_c1 = if bytes[..escape].is_ascii() {
        escape
    } else {
        bytes[..escape]
            .iter()
            .position(|byte| matches!(byte, 0x90 | 0x98 | 0x9d..=0x9f))
            .unwrap_or(escape)
    };
    TrackedStart {
        escape,
        escape_or_c1,
    }
}

fn first_tracked_escape(bytes: &[u8]) -> usize {
    let mut cursor = 0;
    while let Some(offset) = bytes[cursor..].iter().position(|&byte| byte == 0x1b) {
        let escape = cursor + offset;
        cursor = match untracked_sequence_len(&bytes[escape + 1..]) {
            Some(len) => escape + 1 + len,
            None => return escape,
        };
    }
    bytes.len()
}

fn untracked_sequence_len(after_escape: &[u8]) -> Option<usize> {
    match *after_escape.first()? {
        b'[' => {
            let params = after_escape[1..]
                .iter()
                .position(|byte| !matches!(byte, b'0'..=b';' | b'?'))?;
            matches!(after_escape[1 + params], 0x40..=0x7e).then_some(params + 2)
        }
        b']' | b'P' | b'_' | b'^' | b'X' | b'c' => None,
        0x20..=0x7e => Some(1),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::cursor::DecscusrTracker;
    use super::super::kitty_keyboard::KittyKeyboardTracker;
    use super::super::osc::{
        AgentOscStateTracker, DefaultColorEventTracker, DefaultColorOscTracker,
    };
    use super::super::xtgettcap::C1XtgettcapQueryTracker;
    use super::*;

    #[test]
    fn skipping_untracked_prefixes_preserves_every_tracker() {
        const FRAGMENTS: &[&[u8]] = &[
            b"plain text\r\n",
            "\u{9762}\u{1f600}\u{2500}".as_bytes(),
            b"\x1b[38;2;1;2;3m",
            b"\x1b[?2026h",
            b"\x1b[4:3m",
            b"\x1b[u",
            b"\x1b[0q",
            b"\x1b[3 q",
            b"\x1b[0 q",
            b"\x1b[>5u",
            b"\x1b[=1u",
            b"\x1b[<u",
            b"\x1b[>4;2m",
            b"\x1b[>4n",
            b"\x1b(B",
            b"\x1b7",
            b"\x1bc",
            b"\x1b",
            b"\x1b[3",
            b"\x1b[3\nm",
            b"\x1b\x90+q544e\x9c",
            b"\x90+q544e\x9c",
            b"\x1bP+q544e\x1b\\",
            b"\x1bP+q544e\x9c",
            b"\x1b]0;title\x07",
            b"\x1b]9;4;3;\x1b\\",
            b"\x1b]10;?\x07",
            b"\x1b]11;red\x1b\\",
            b"\x1b_Ga=1;",
            b"\x1b\\",
            b"\x9d",
            b"\x18",
            b"\x07",
            b"\\",
            b"]10;?",
            b"[",
        ];

        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |bound: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % bound as u64) as usize
        };
        for _ in 0..3_000 {
            let stream: Vec<u8> = (0..next(24) + 1)
                .flat_map(|_| FRAGMENTS[next(FRAGMENTS.len())].iter().copied())
                .collect();
            let chunk_len = next(40) + 1;

            let mut full = Trackers::default();
            let mut skipped = Trackers::default();
            for chunk in stream.chunks(chunk_len) {
                let expected = full.observe(
                    chunk,
                    TrackedStart {
                        escape: 0,
                        escape_or_c1: 0,
                    },
                );
                let actual = skipped.observe(chunk, tracked_start(chunk));
                assert_eq!(actual, expected, "chunk_len={chunk_len} stream={stream:?}");
            }
        }
    }

    #[derive(Debug, Default)]
    struct Trackers {
        color: DefaultColorOscTracker,
        color_events: DefaultColorEventTracker,
        agent_osc: AgentOscStateTracker,
        keyboard: KittyKeyboardTracker,
        xtgettcap: C1XtgettcapQueryTracker,
        decscusr: DecscusrTracker,
    }

    impl Trackers {
        fn observe(&mut self, bytes: &[u8], start: TrackedStart) -> String {
            let from = |idle: bool, offset: usize| if idle { offset } else { 0 };
            let color = self
                .color
                .observe(&bytes[from(self.color.is_idle(), start.escape)..]);
            let title = self
                .agent_osc
                .observe(&bytes[from(self.agent_osc.is_idle(), start.escape)..]);
            self.keyboard
                .observe(&bytes[from(self.keyboard.is_idle(), start.escape)..]);
            self.decscusr
                .observe(&bytes[from(self.decscusr.is_idle(), start.escape)..]);
            let events_from = from(self.color_events.is_idle(), start.escape);
            self.color_events.observe(&bytes[events_from..]);
            let mut events = self.color_events.drain_pending();
            for event in &mut events {
                event.end_offset += events_from;
            }
            let responses_from = from(self.xtgettcap.is_idle(), start.escape_or_c1);
            self.xtgettcap.observe(&bytes[responses_from..]);
            let mut responses = self.xtgettcap.drain_pending();
            for response in &mut responses {
                response.end_offset += responses_from;
            }
            format!("{color} {title} {events:?} {responses:?} {self:?}")
        }
    }
}
