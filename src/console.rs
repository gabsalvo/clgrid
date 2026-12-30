//! Raw Windows console access for the attached view. The grid view uses crossterm instead.
use std::io::Write;
use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Console::*;
use windows_sys::Win32::System::Threading::WaitForSingleObject;

/// Puts stdin in VT input mode for as long as it lives, then restores the previous mode.
pub struct RawInput {
    stdin: HANDLE,
    saved: u32,
    surrogate: Option<u16>,
}

impl RawInput {
    pub fn new() -> std::io::Result<Self> {
        unsafe {
            let stdin = GetStdHandle(STD_INPUT_HANDLE);
            let mut saved = 0;
            if GetConsoleMode(stdin, &mut saved) == 0
                || SetConsoleMode(stdin, ENABLE_VIRTUAL_TERMINAL_INPUT | ENABLE_EXTENDED_FLAGS) == 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(Self { stdin, saved, surrogate: None })
        }
    }

    /// Waits up to `timeout_ms` and returns whatever was typed, as UTF-8. Reading records rather
    /// than bytes means a focus or resize record can never block the caller.
    pub fn read(&mut self, timeout_ms: u32) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        unsafe {
            if WaitForSingleObject(self.stdin, timeout_ms) != WAIT_OBJECT_0 {
                return Ok(out);
            }
            loop {
                let mut records: [INPUT_RECORD; 256] = std::mem::zeroed();
                let mut n = 0;
                if ReadConsoleInputW(self.stdin, records.as_mut_ptr(), 256, &mut n) == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                for r in &records[..n as usize] {
                    if r.EventType as u32 != KEY_EVENT {
                        continue;
                    }
                    let key = r.Event.KeyEvent;
                    let unit = key.uChar.UnicodeChar;
                    // Key-up of Alt carries the character of an Alt+numpad code.
                    let alt_code = key.bKeyDown == 0 && key.wVirtualKeyCode == 0x12 && unit != 0;
                    if alt_code || (key.bKeyDown != 0 && (unit != 0 || key.wVirtualKeyCode == 0)) {
                        for _ in 0..key.wRepeatCount.max(1) {
                            self.push_unit(unit, &mut out);
                        }
                    }
                }
                let mut left = 0;
                if out.len() > 64 * 1024 || GetNumberOfConsoleInputEvents(self.stdin, &mut left) == 0 || left == 0 {
                    return Ok(out);
                }
            }
        }
    }

    fn push_unit(&mut self, unit: u16, out: &mut Vec<u8>) {
        let units = match self.surrogate.take() {
            Some(high) => vec![high, unit],
            None if (0xd800..0xdc00).contains(&unit) => {
                self.surrogate = Some(unit);
                return;
            }
            None => vec![unit],
        };
        for c in char::decode_utf16(units).flatten() {
            out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        }
    }
}

impl Drop for RawInput {
    fn drop(&mut self) {
        unsafe {
            SetConsoleMode(self.stdin, self.saved);
        }
    }
}

/// Lets the terminal interpret escape codes, and stops it adding a carriage return after `\n`.
pub fn enable_vt_output() {
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        if GetConsoleMode(out, &mut mode) != 0 {
            SetConsoleMode(
                out,
                mode | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING | DISABLE_NEWLINE_AUTO_RETURN,
            );
        }
    }
}

/// Writes session output to the terminal, holding back a character split across two reads.
#[derive(Default)]
pub struct Utf8Out {
    carry: Vec<u8>,
}

impl Utf8Out {
    pub fn write(&mut self, bytes: &[u8]) {
        self.carry.extend_from_slice(bytes);
        let keep = incomplete_tail(&self.carry);
        let ready = self.carry.len() - keep;
        if ready > 0 {
            write_all(&String::from_utf8_lossy(&self.carry[..ready]));
            self.carry.drain(..ready);
        }
    }
}

pub fn write_all(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}

/// How many bytes at the end belong to a character that is not complete yet.
fn incomplete_tail(b: &[u8]) -> usize {
    for back in 1..=b.len().min(3) {
        let byte = b[b.len() - back];
        let need = match byte {
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            0x80..=0xbf => continue,
            _ => return 0,
        };
        return if need > back { back } else { 0 };
    }
    0
}

#[cfg(test)]
mod tests {
    use super::incomplete_tail;

    #[test]
    fn split_characters_are_held_back() {
        let s = "a漢🙂".as_bytes();
        let held: Vec<usize> = (0..=s.len()).map(|n| incomplete_tail(&s[..n])).collect();
        assert_eq!(held, [0, 0, 1, 2, 0, 1, 2, 3, 0]);
        assert_eq!(incomplete_tail(&[0x80, 0x80, 0x80, 0x80]), 0);
    }
}
