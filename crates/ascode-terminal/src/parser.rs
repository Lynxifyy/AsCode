//! Byte-level VT parser.
//!
//! Follows the DEC/xterm state machine: ground text, `ESC` sequences, `CSI`
//! with parameters, private markers and intermediates, `OSC` strings and the
//! ignored `DCS`/`SOS`/`PM`/`APC` strings. The parser only classifies bytes;
//! what each sequence *means* is the emulator's job.

/// One parameter group: `;` separates groups, `:` separates sub-parameters
/// inside a group (`38:2::1:2:3`).
pub type Params = Vec<Vec<Option<u16>>>;

/// A parsed `CSI` (control sequence introducer) sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Csi {
    pub params: Params,
    /// `?`, `>`, `<` or `=`, when the sequence carried one.
    pub private: Option<u8>,
    pub intermediates: Vec<u8>,
    pub final_byte: u8,
}

impl Csi {
    /// The first parameter, or `default` when omitted or empty.
    pub fn param(&self, index: usize, default: u16) -> u16 {
        self.param_opt(index).unwrap_or(default)
    }

    /// The first parameter, distinguishing "omitted" (`None`) from a value.
    pub fn param_opt(&self, index: usize) -> Option<u16> {
        self.params
            .get(index)
            .and_then(|group| group.first().copied().flatten())
    }

    /// All sub-parameters of group `index`, in order.
    pub fn group(&self, index: usize) -> &[Option<u16>] {
        self.params.get(index).map(Vec::as_slice).unwrap_or(&[])
    }

    /// True when the sequence is private to a vendor (`?`, `>`, `<`, `=`).
    pub fn is_private(&self, marker: u8) -> bool {
        self.private == Some(marker)
    }
}

/// A single `ESC` (not `CSI`) sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Esc {
    pub intermediates: Vec<u8>,
    pub final_byte: u8,
}

/// What the parser hands to the emulator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// A printable character, already decoded from UTF-8.
    Print(char),
    /// A C0 control byte (`BEL`, `BS`, `HT`, `LF`, `CR`, ...).
    Execute(u8),
    Csi(Csi),
    Esc(Esc),
    /// An operating-system command string, without its terminator.
    Osc(Vec<u8>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Escape,
    EscapeIntermediate,
    CsiEntry,
    CsiParam,
    CsiIntermediate,
    CsiIgnore,
    /// `OSC`, `DCS`, `SOS`, `PM` and `APC` share one state; only `OSC` keeps
    /// its payload.
    String,
    StringEscape,
}

#[derive(Debug, Clone)]
pub struct Parser {
    state: State,
    params: Params,
    /// Index of the group currently being filled.
    group: usize,
    current: Option<u16>,
    /// True when the current group has a sub-parameter in progress.
    saw_sub: bool,
    private: Option<u8>,
    intermediates: Vec<u8>,
    string: Vec<u8>,
    /// `OSC` keeps its payload, the other strings are dropped.
    keep_string: bool,
    utf8: [u8; 4],
    utf8_len: usize,
    utf8_need: usize,
}

impl Default for Parser {
    fn default() -> Self {
        Parser::new()
    }
}

impl Parser {
    pub fn new() -> Self {
        Parser {
            state: State::Ground,
            params: Vec::new(),
            group: 0,
            current: None,
            saw_sub: false,
            private: None,
            intermediates: Vec::new(),
            string: Vec::new(),
            keep_string: false,
            utf8: [0; 4],
            utf8_len: 0,
            utf8_need: 0,
        }
    }

    /// Feed one byte. `sink` receives every complete action.
    pub fn advance(&mut self, byte: u8, sink: &mut impl FnMut(Action)) {
        match self.state {
            State::Ground => self.ground(byte, sink),
            State::Escape => self.escape(byte, sink),
            State::EscapeIntermediate => {
                if (0x20..=0x2f).contains(&byte) {
                    self.intermediates.push(byte);
                } else if (0x30..=0x7e).contains(&byte) {
                    self.state = State::Ground;
                    sink(Action::Esc(Esc {
                        intermediates: std::mem::take(&mut self.intermediates),
                        final_byte: byte,
                    }));
                } else {
                    self.state = State::Ground;
                }
            }
            State::CsiEntry | State::CsiParam | State::CsiIntermediate | State::CsiIgnore => {
                self.csi(byte, sink)
            }
            State::String => {
                match byte {
                    0x07 => self.finish_string(sink),
                    0x1b => self.state = State::StringEscape,
                    // C0 controls inside a string are executed, not stored.
                    0x00..=0x06 | 0x08..=0x0d | 0x0e..=0x1a | 0x1c..=0x1f => {
                        sink(Action::Execute(byte))
                    }
                    _ => {
                        if self.keep_string && self.string.len() < 8192 {
                            self.string.push(byte);
                        }
                    }
                }
            }
            State::StringEscape => {
                if byte == b'\\' {
                    self.finish_string(sink);
                } else {
                    // Not a string terminator: the escape was a stray; drop it.
                    self.state = State::Ground;
                }
            }
        }
    }

    /// Feed a whole chunk.
    pub fn feed(&mut self, bytes: &[u8], sink: &mut impl FnMut(Action)) {
        for &byte in bytes {
            self.advance(byte, sink);
        }
    }

    fn finish_string(&mut self, sink: &mut impl FnMut(Action)) {
        self.state = State::Ground;
        if self.keep_string {
            let payload = std::mem::take(&mut self.string);
            sink(Action::Osc(payload));
        }
        self.string.clear();
        self.keep_string = false;
    }

    fn ground(&mut self, byte: u8, sink: &mut impl FnMut(Action)) {
        if self.utf8_need > 0 {
            if (0x80..=0xbf).contains(&byte) {
                self.utf8[self.utf8_len] = byte;
                self.utf8_len += 1;
                if self.utf8_len == self.utf8_need {
                    let text = std::str::from_utf8(&self.utf8[..self.utf8_len]).ok();
                    let ch = text
                        .and_then(|t| t.chars().next())
                        .unwrap_or(char::REPLACEMENT_CHARACTER);
                    self.utf8_need = 0;
                    self.utf8_len = 0;
                    sink(Action::Print(ch));
                }
                return;
            }
            // Truncated sequence: report replacement and reprocess this byte.
            self.utf8_need = 0;
            self.utf8_len = 0;
            sink(Action::Print(char::REPLACEMENT_CHARACTER));
        }
        match byte {
            0x1b => {
                self.state = State::Escape;
                self.intermediates.clear();
            }
            0x00..=0x1f => sink(Action::Execute(byte)),
            0x7f => sink(Action::Execute(0x7f)),
            0x20..=0x7e => sink(Action::Print(byte as char)),
            0xc2..=0xdf => {
                self.utf8[0] = byte;
                self.utf8_len = 1;
                self.utf8_need = 2;
            }
            0xe0..=0xef => {
                self.utf8[0] = byte;
                self.utf8_len = 1;
                self.utf8_need = 3;
            }
            0xf0..=0xf4 => {
                self.utf8[0] = byte;
                self.utf8_len = 1;
                self.utf8_need = 4;
            }
            _ => sink(Action::Print(char::REPLACEMENT_CHARACTER)),
        }
    }

    fn escape(&mut self, byte: u8, sink: &mut impl FnMut(Action)) {
        match byte {
            b'[' => {
                self.state = State::CsiEntry;
                self.params.clear();
                self.params.push(vec![None]);
                self.group = 0;
                self.current = None;
                self.saw_sub = false;
                self.private = None;
                self.intermediates.clear();
            }
            b']' => {
                self.state = State::String;
                self.keep_string = true;
                self.string.clear();
            }
            b'P' | b'X' | b'^' | b'_' => {
                self.state = State::String;
                self.keep_string = false;
                self.string.clear();
            }
            0x20..=0x2f => {
                self.intermediates.push(byte);
                self.state = State::EscapeIntermediate;
            }
            0x1b => {}
            0x00..=0x1f => sink(Action::Execute(byte)),
            _ => {
                self.state = State::Ground;
                sink(Action::Esc(Esc {
                    intermediates: std::mem::take(&mut self.intermediates),
                    final_byte: byte,
                }));
            }
        }
    }

    fn csi(&mut self, byte: u8, sink: &mut impl FnMut(Action)) {
        match byte {
            b'0'..=b'9' => {
                self.state = State::CsiParam;
                let digit = (byte - b'0') as u32;
                let value = self.current.unwrap_or(0) as u32 * 10 + digit;
                self.current = Some(value.min(u16::MAX as u32) as u16);
            }
            b';' => {
                self.state = State::CsiParam;
                self.push_param();
                self.params.push(vec![None]);
                self.group += 1;
            }
            b':' => {
                self.state = State::CsiParam;
                self.saw_sub = true;
                let value = self.current.take();
                if let Some(group) = self.params.get_mut(self.group) {
                    if group.len() == 1 && group[0].is_none() {
                        group.clear();
                    }
                    group.push(value);
                }
            }
            b'<' | b'=' | b'>' | b'?' => {
                if self.state == State::CsiEntry {
                    self.private = Some(byte);
                    self.state = State::CsiParam;
                } else {
                    self.state = State::CsiIgnore;
                }
            }
            0x20..=0x2f => {
                self.push_param();
                self.intermediates.push(byte);
                self.state = State::CsiIntermediate;
            }
            0x40..=0x7e => {
                self.push_param();
                self.state = State::Ground;
                sink(Action::Csi(Csi {
                    params: std::mem::take(&mut self.params),
                    private: self.private.take(),
                    intermediates: std::mem::take(&mut self.intermediates),
                    final_byte: byte,
                }));
                self.params.push(vec![None]);
                self.group = 0;
                self.saw_sub = false;
            }
            0x1b => {
                self.state = State::Escape;
                self.intermediates.clear();
            }
            0x00..=0x1f => sink(Action::Execute(byte)),
            _ => self.state = State::CsiIgnore,
        }
    }

    fn push_param(&mut self) {
        let value = self.current.take();
        if let Some(group) = self.params.get_mut(self.group) {
            if self.saw_sub {
                if group.len() == 1 && group[0].is_none() {
                    group.clear();
                }
                if value.is_some() || group.len() > 1 {
                    group.push(value);
                }
            } else {
                group.clear();
                group.push(value);
            }
        }
        self.saw_sub = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(bytes: &[u8]) -> Vec<Action> {
        let mut parser = Parser::new();
        let mut actions = Vec::new();
        parser.feed(bytes, &mut |action| actions.push(action));
        actions
    }

    #[test]
    fn plain_text_prints_character_by_character() {
        assert_eq!(parse(b"hi"), vec![Action::Print('h'), Action::Print('i')]);
    }

    #[test]
    fn utf8_survives_being_split_across_feeds() {
        let mut parser = Parser::new();
        let mut actions = Vec::new();
        parser.feed(b"caf\xc3", &mut |a| actions.push(a));
        parser.feed(b"\xa9", &mut |a| actions.push(a));
        assert_eq!(
            actions,
            vec![
                Action::Print('c'),
                Action::Print('a'),
                Action::Print('f'),
                Action::Print('é'),
            ]
        );
    }

    #[test]
    fn a_truncated_utf8_sequence_becomes_a_replacement_character() {
        let mut parser = Parser::new();
        let mut actions = Vec::new();
        parser.feed(b"\xc3", &mut |a| actions.push(a));
        parser.feed(b"a", &mut |a| actions.push(a));
        assert_eq!(
            actions,
            vec![
                Action::Print(char::REPLACEMENT_CHARACTER),
                Action::Print('a')
            ]
        );
    }

    #[test]
    fn sgr_parameters_and_private_modes() {
        assert_eq!(
            parse(b"\x1b[1;32m"),
            vec![Action::Csi(Csi {
                params: vec![vec![Some(1)], vec![Some(32)]],
                private: None,
                intermediates: Vec::new(),
                final_byte: b'm',
            })]
        );
        let actions = parse(b"\x1b[?1049h");
        let Action::Csi(csi) = &actions[0] else {
            panic!("expected csi");
        };
        assert!(csi.is_private(b'?'));
        assert_eq!(csi.param(0, 0), 1049);
        assert_eq!(csi.final_byte, b'h');
    }

    #[test]
    fn omitted_parameters_stay_distinct_from_zero() {
        let actions = parse(b"\x1b[;5H");
        let Action::Csi(csi) = &actions[0] else {
            panic!("expected csi");
        };
        assert_eq!(csi.param_opt(0), None);
        assert_eq!(csi.param_opt(1), Some(5));
        assert_eq!(csi.param(0, 1), 1);
    }

    #[test]
    fn colon_subparameters_are_kept_in_their_group() {
        let actions = parse(b"\x1b[38:2::1:2:3m");
        let Action::Csi(csi) = &actions[0] else {
            panic!("expected csi");
        };
        assert_eq!(
            csi.group(0),
            &[Some(38), Some(2), None, Some(1), Some(2), Some(3)]
        );
    }

    #[test]
    fn intermediate_bytes_are_recorded() {
        let actions = parse(b"\x1b[?25$p");
        let Action::Csi(csi) = &actions[0] else {
            panic!("expected csi");
        };
        assert_eq!(csi.intermediates, vec![b'$']);
        assert_eq!(csi.final_byte, b'p');
    }

    #[test]
    fn osc_payloads_come_through_with_bel_and_st_terminators() {
        assert_eq!(
            parse(b"\x1b]0;my title\x07"),
            vec![Action::Osc(b"0;my title".to_vec())]
        );
        assert_eq!(
            parse(b"\x1b]2;other\x1b\\"),
            vec![Action::Osc(b"2;other".to_vec())]
        );
    }

    #[test]
    fn an_osc_split_across_feeds_is_reassembled() {
        let mut parser = Parser::new();
        let mut actions = Vec::new();
        parser.feed(b"\x1b]0;half", &mut |a| actions.push(a));
        parser.feed(b" and half\x07", &mut |a| actions.push(a));
        assert_eq!(actions, vec![Action::Osc(b"0;half and half".to_vec())]);
    }

    #[test]
    fn dcs_and_apc_strings_are_dropped_entirely() {
        assert_eq!(
            parse(b"\x1bPq#0;2;0;0;0\x1b\\ok"),
            vec![Action::Print('o'), Action::Print('k')]
        );
        assert_eq!(
            parse(b"\x1b_Gi=1;AAAA\x1b\\ok"),
            vec![Action::Print('o'), Action::Print('k')]
        );
    }

    #[test]
    fn escape_sequences_carry_intermediates() {
        assert_eq!(
            parse(b"\x1b(0"),
            vec![Action::Esc(Esc {
                intermediates: vec![b'('],
                final_byte: b'0',
            })]
        );
        assert_eq!(
            parse(b"\x1b7"),
            vec![Action::Esc(Esc {
                intermediates: Vec::new(),
                final_byte: b'7',
            })]
        );
    }

    #[test]
    fn control_bytes_are_executed_inside_csi() {
        // A newline in the middle of a sequence cancels it.
        let actions = parse(b"\x1b[12\nH");
        assert!(actions.contains(&Action::Execute(b'\n')));
    }

    #[test]
    fn a_sequence_split_between_esc_and_bracket_still_parses() {
        let mut parser = Parser::new();
        let mut actions = Vec::new();
        parser.feed(b"\x1b", &mut |a| actions.push(a));
        parser.feed(b"[31m", &mut |a| actions.push(a));
        let Action::Csi(csi) = &actions[0] else {
            panic!("expected csi, got {actions:?}");
        };
        assert_eq!(csi.final_byte, b'm');
        assert_eq!(csi.param(0, 0), 31);
    }
}
