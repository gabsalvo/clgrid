//! Small scanners over terminal byte streams.
//! Output side: terminal modes that `vt100` does not track but an attach must restore.
//! Input side: the detach key, and keys that may have answered a prompt.

#[derive(Default)]
enum State {
    #[default]
    Ground,
    Esc,
    Csi(Vec<u8>),
}

/// Tracks modes a session has switched on, across arbitrary chunk boundaries.
#[derive(Default)]
pub struct OutputScan {
    state: State,
    pub win32_input: bool,
    pub focus_events: bool,
    kitty: Vec<u16>,
    cursor_queries: u32,
}

impl OutputScan {
    pub fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.state = match std::mem::take(&mut self.state) {
                State::Ground if b == 0x1b => State::Esc,
                State::Ground => State::Ground,
                State::Esc if b == b'[' => State::Csi(Vec::new()),
                State::Esc if b == 0x1b => State::Esc,
                State::Esc => State::Ground,
                State::Csi(_) if b == 0x1b => State::Esc,
                State::Csi(buf) if (0x40..=0x7e).contains(&b) => {
                    self.dispatch(&buf, b);
                    State::Ground
                }
                State::Csi(buf) if buf.len() > 64 => State::Ground,
                State::Csi(mut buf) => {
                    buf.push(b);
                    State::Csi(buf)
                }
            };
        }
    }

    fn dispatch(&mut self, params: &[u8], last: u8) {
        let text = String::from_utf8_lossy(params);
        match last {
            b'h' | b'l' if text.starts_with('?') => {
                for p in text[1..].split(';') {
                    match p {
                        "9001" => self.win32_input = last == b'h',
                        "1004" => self.focus_events = last == b'h',
                        _ => {}
                    }
                }
            }
            b'n' if text == "6" => self.cursor_queries += 1,
            b'u' => {
                let number = |s: &str| s.split(';').next().and_then(|n| n.parse().ok());
                if let Some(rest) = text.strip_prefix('>') {
                    self.kitty.push(number(rest).unwrap_or(0));
                } else if let Some(rest) = text.strip_prefix('<') {
                    for _ in 0..number(rest).unwrap_or(1).max(1) {
                        self.kitty.pop();
                    }
                }
            }
            _ => {}
        }
    }

    pub fn take_cursor_queries(&mut self) -> u32 {
        std::mem::take(&mut self.cursor_queries)
    }

    /// Escape codes that switch the outer terminal into this session's modes.
    pub fn restore(&self) -> String {
        let mut s = String::new();
        if self.win32_input {
            s += "\x1b[?9001h";
        }
        if self.focus_events {
            s += "\x1b[?1004h";
        }
        if let Some(flags) = self.kitty.last() {
            s += &format!("\x1b[>{flags}u");
        }
        s
    }

    /// Escape codes that put the outer terminal back to neutral after a detach.
    pub fn reset(&self) -> String {
        let mut s = String::from(
            "\x1b[?2026l\x1b[?9001l\x1b[?1004l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1005l\x1b[?2004l\x1b[?1l\x1b>\x1b[r\x1b[0m",
        );
        if !self.kitty.is_empty() {
            s += "\x1b[<9u";
        }
        s
    }
}

/// What the user typed while attached.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Typed {
    /// Bytes to pass to the session, unchanged.
    pub forward: Vec<u8>,
    pub detach: bool,
    /// Enter, Esc or a digit was pressed: a prompt may have been answered.
    pub answer_key: bool,
    pub redraw: bool,
}

/// Splits keyboard input for an attached session. Everything passes through except the
/// detach keys, Ctrl+Q and F12. Many laptops use F12 for something else.
#[derive(Default)]
pub struct InputScan {
    /// An unfinished key sequence.
    held: Vec<u8>,
    /// An unfinished console record, still wrapped.
    raw: Vec<u8>,
    /// Inside a bracketed paste, which can span several reads.
    pasting: bool,
    /// First half of a UTF-16 pair from `unwrap_records`.
    surrogate: Option<u16>,
}

impl InputScan {
    pub fn feed(&mut self, bytes: &[u8]) -> Typed {
        let mut buf = std::mem::take(&mut self.held);
        let mut raw = std::mem::take(&mut self.raw);
        raw.extend_from_slice(bytes);
        buf.extend(self.unwrap_records(&raw));
        let mut out = Typed::default();
        let mut i = 0;
        while i < buf.len() {
            if buf[i] == 0x1b && i + 1 == buf.len() {
                // The console can deliver Esc before the rest of a key's sequence.
                self.held = vec![0x1b];
                return out;
            }
            if buf[i] == 0x1b && buf.get(i + 1) == Some(&b'[') {
                let Some(len) = buf[i + 2..].iter().position(|b| (0x40..=0x7e).contains(b)) else {
                    if buf.len() - i < 64 {
                        self.held = buf[i..].to_vec();
                    } else {
                        out.forward.extend_from_slice(&buf[i..]);
                    }
                    return out;
                };
                let end = i + 2 + len + 1;
                let (params, last) = (&buf[i + 2..end - 1], buf[end - 1]);
                match (params, last) {
                    (b"24", b'~') | (b"113;5", b'u') if !self.pasting => {
                        out.detach = true;
                        return out;
                    }
                    (b"200", b'~') => self.pasting = true,
                    (b"201", b'~') => self.pasting = false,
                    (_, b'_') => match win32_key(params) {
                        Some((123, true, 0) | (81, true, CTRL)) => {
                            out.detach = true;
                            return out;
                        }
                        // The matching key-up, which can arrive right after an attach.
                        Some((123, false, 0) | (81, false, CTRL)) => {
                            i = end;
                            continue;
                        }
                        Some((13 | 27 | 48..=57 | 96..=105, true, _)) => out.answer_key = true,
                        Some((76, true, CTRL)) => out.redraw = true,
                        _ => {}
                    },
                    _ => {}
                }
                out.forward.extend_from_slice(&buf[i..end]);
                i = end;
                continue;
            }
            if !self.pasting {
                match buf[i] {
                    0x11 => {
                        out.detach = true;
                        return out;
                    }
                    b'\r' | b'0'..=b'9' => out.answer_key = true,
                    0x0c => out.redraw = true,
                    _ => {}
                }
            }
            out.forward.push(buf[i]);
            i += 1;
        }
        out
    }

    /// In win32-input-mode the console sends input that did not come from a physical key one UTF-16
    /// unit at a time, as `ESC[0;0;unit;down;..._`. Turns those back into plain text.
    fn unwrap_records(&mut self, buf: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(buf.len());
        let mut i = 0;
        while i < buf.len() {
            if is_partial_record(&buf[i..]) {
                self.raw = buf[i..].to_vec();
                break;
            }
            let record = buf[i..].strip_prefix(RECORD).and_then(|rest| {
                let len = rest.iter().position(|b| !b.is_ascii_digit() && *b != b';')?;
                let mut n = std::str::from_utf8(&rest[..len]).ok()?.split(';');
                let unit = n.next()?.parse::<u16>().ok()?;
                (rest[len] == b'_').then(|| (unit, n.next() == Some("1"), 6 + len + 1))
            });
            let Some((unit, down, len)) = record else {
                out.push(buf[i]);
                i += 1;
                continue;
            };
            i += len;
            if !down {
                continue;
            }
            if (0xd800..0xdc00).contains(&unit) {
                self.surrogate = Some(unit);
                continue;
            }
            let units = self.surrogate.take().into_iter().chain([unit]);
            for c in char::decode_utf16(units).flatten() {
                out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            }
        }
        out
    }

    pub fn is_holding(&self) -> bool {
        !self.held.is_empty() || !self.raw.is_empty()
    }

    /// Releases an unfinished sequence when nothing more arrived. A lone Esc is the Esc key.
    pub fn flush(&mut self) -> Typed {
        let mut forward = std::mem::take(&mut self.held);
        forward.append(&mut self.raw);
        Typed { answer_key: forward == b"\x1b" && !self.pasting, forward, ..Default::default() }
    }
}

const RECORD: &[u8] = b"\x1b[0;0;";

fn is_partial_record(b: &[u8]) -> bool {
    match b.strip_prefix(RECORD) {
        Some(rest) => rest.len() < 32 && rest.iter().all(|c| c.is_ascii_digit() || *c == b';'),
        None => RECORD.starts_with(b),
    }
}

const CTRL: u32 = 1;

/// Parses win32-input-mode `Vk;Sc;Uc;Kd;Cs;Rc` into virtual key, is down, and modifiers:
/// 0 for none, `CTRL` for Ctrl alone, 2 for anything else. AltGr is Ctrl+Alt, so it is not `CTRL`.
fn win32_key(params: &[u8]) -> Option<(u32, bool, u32)> {
    let text = std::str::from_utf8(params).ok()?;
    let mut n = text.split(';').map(|p| p.parse::<u32>().unwrap_or(0));
    let vk = n.next()?;
    let (_scan, _char) = (n.next(), n.next());
    let down = n.next().unwrap_or(0) == 1;
    let state = n.next().unwrap_or(0);
    let (ctrl, alt_shift) = (state & 0x0c != 0, state & 0x13 != 0);
    let mods = match (ctrl, alt_shift) {
        (false, false) => 0,
        (true, false) => CTRL,
        _ => 2,
    };
    Some((vk, down, mods))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_modes_survive_split_chunks() {
        let mut s = OutputScan::default();
        for b in b"\x1b[?9001h\x1b[?1004;2004hhello\x1b[>1u\x1b[6n" {
            s.feed(&[*b]);
        }
        assert!(s.win32_input && s.focus_events);
        assert_eq!(s.take_cursor_queries(), 1);
        assert_eq!(s.take_cursor_queries(), 0);
        assert_eq!(s.restore(), "\x1b[?9001h\x1b[?1004h\x1b[>1u");
        s.feed(b"\x1b[?9001l\x1b[?1004l\x1b[<u");
        assert_eq!(s.restore(), "");
    }

    #[test]
    fn f12_detaches_in_both_encodings() {
        for seq in [&b"\x1b[24~"[..], b"\x1b[123;88;0;1;0;1_", b"\x1b[123;88;0;1;32;1_"] {
            let t = InputScan::default().feed(seq);
            assert!(t.detach && t.forward.is_empty(), "{seq:?}");
        }
        // Shift+F12 and F11 belong to the session.
        for seq in [&b"\x1b[24;2~"[..], b"\x1b[23~", b"\x1b[123;88;0;1;16;1_"] {
            let t = InputScan::default().feed(seq);
            assert!(!t.detach);
            assert_eq!(t.forward, seq);
        }
    }

    #[test]
    fn ctrl_q_detaches_in_every_encoding() {
        // Plain, left Ctrl, right Ctrl with Num Lock, and the kitty protocol.
        for seq in [&b"\x11"[..], b"\x1b[81;16;17;1;8;1_", b"\x1b[81;16;17;1;36;1_", b"\x1b[113;5u"] {
            let t = InputScan::default().feed(seq);
            assert!(t.detach && t.forward.is_empty(), "{seq:?}");
        }
        assert!(InputScan::default().feed(&wrapped("\x11")).detach);
        // q, Shift+Q, AltGr+Q (which types @ on some keyboards) and pasted text belong to the session.
        let paste = b"\x1b[200~a\x11b\x1b[201~";
        for seq in [&b"q"[..], b"\x1b[81;16;81;1;16;1_", b"\x1b[81;16;64;1;9;1_", paste] {
            let t = InputScan::default().feed(seq);
            assert!(!t.detach, "{seq:?}");
            assert_eq!(t.forward, seq);
        }
    }

    #[test]
    fn f12_split_across_reads_still_detaches() {
        let mut s = InputScan::default();
        for part in [&b"\x1b"[..], b"[2", b"4"] {
            assert_eq!(s.feed(part), Typed::default());
            assert!(s.is_holding());
        }
        assert!(s.feed(b"~").detach);
    }

    fn wrapped(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(|u| format!("\x1b[0;0;{u};1;0;1_\x1b[0;0;{u};0;0;1_").into_bytes()).collect()
    }

    #[test]
    fn input_wrapped_by_the_console_is_unwrapped() {
        assert!(InputScan::default().feed(&wrapped("\x1b[24~")).detach);
        assert_eq!(InputScan::default().feed(&wrapped("è漢🙂\x1b[A")).forward, "è漢🙂\x1b[A".as_bytes());
        // Split at every possible point.
        let all = wrapped("\x1b[24~");
        for cut in 0..all.len() {
            let mut s = InputScan::default();
            assert!(s.feed(&all[..cut]).detach || s.feed(&all[cut..]).detach, "cut at {cut}");
        }
        // Real keys keep their full record.
        let shift_enter = b"\x1b[13;28;13;1;16;1_";
        assert_eq!(InputScan::default().feed(shift_enter).forward, shift_enter);
    }

    #[test]
    fn text_before_detach_is_kept() {
        let t = InputScan::default().feed(b"hi\x1b[24~");
        assert!(t.detach);
        assert_eq!(t.forward, b"hi");
    }

    #[test]
    fn everything_else_passes_through_unchanged() {
        for seq in [&b"\x1b"[..], b"\x1b[A", b" ", b"\x1b[<0;10;5M", b"\x1b\r", "è漢".as_bytes(), b"\x03"] {
            let mut s = InputScan::default();
            let t = s.feed(seq);
            assert_eq!([t.forward, s.flush().forward].concat(), seq);
            assert!(!t.detach);
        }
    }

    #[test]
    fn answer_keys_are_noticed_but_not_in_pastes_or_arrows() {
        let hit = |b: &[u8]| {
            let mut s = InputScan::default();
            s.feed(b).answer_key | s.flush().answer_key
        };
        assert!(hit(b"\r") && hit(b"1") && hit(b"\x1b") && hit(b"\x1b[13;28;13;1;0;1_"));
        assert!(!hit(b"\x1b[A") && !hit(b"abc") && !hit(b"\x1b[13;28;13;0;0;1_"));
        assert!(!hit(b"\x1b[200~line 1\r\x1b[201~"));
    }

    #[test]
    fn unfinished_sequence_can_be_flushed() {
        let mut s = InputScan::default();
        s.feed(b"\x1b[");
        assert_eq!(s.flush().forward, b"\x1b[");
        assert_eq!(s.flush(), Typed::default());
    }
}
