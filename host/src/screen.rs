use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    grid::Dimensions,
    index::{Column, Line},
    term::{
        Config, TermMode as Mode,
        cell::{Cell, Flags},
    },
    vte::ansi::{Color, KeyboardModes, NamedColor, Processor, Rgb},
};
use std::{
    fmt::Write,
    sync::mpsc::{self, Receiver, Sender},
};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Size(pub u16, pub u16);
impl Dimensions for Size {
    fn columns(&self) -> usize {
        self.0 as usize
    }
    fn screen_lines(&self) -> usize {
        self.1 as usize
    }
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
}
struct Events(Sender<Event>);
impl EventListener for Events {
    fn send_event(&self, event: Event) {
        if matches!(
            event,
            Event::PtyWrite(_) | Event::ColorRequest(..) | Event::TextAreaSizeRequest(_)
        ) {
            let _ = self.0.send(event);
        }
    }
}

pub struct Screen {
    term: Term<Events>,
    parser: Processor,
    events: Receiver<Event>,
    pending: Vec<u8>,
    primary: String,
    pub size: Size,
    pub status: crate::program_status::ProgramStatus,
    pub directory: Option<String>,
    mouse: u16,
}
impl Screen {
    pub fn new(size: Size) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            term: Term::new(
                Config {
                    scrolling_history: 1500,
                    kitty_keyboard: true,
                    ..Config::default()
                },
                &size,
                Events(tx),
            ),
            parser: Processor::new(),
            events: rx,
            pending: vec![],
            primary: String::new(),
            size,
            directory: None,
            status: Default::default(),
            mouse: 0,
        }
    }
    pub fn resize(&mut self, size: Size) {
        self.size = size;
        self.term.resize(size)
    }
    fn process(&mut self, data: &[u8], output: &mut Vec<u8>, answers: &mut Vec<u8>) {
        let was_alt = self.term.mode().contains(Mode::ALT_SCREEN);
        let mut query = false;
        if let Some(csi) = data.strip_prefix(b"\x1b[") {
            let (&end, args) = csi.split_last().unwrap();
            query = matches!(end, b'n' | b'c')
                || (end == b't'
                    && matches!(
                        args,
                        b"11" | b"13" | b"14" | b"15" | b"16" | b"18" | b"19" | b"20" | b"21"
                    ))
                || csi == b"?u"
                || csi.ends_with(b"$p")
                || csi == b">q"
                || csi.ends_with(b"*y");
            if let Some(params) = args
                .strip_prefix(b"?")
                .filter(|_| matches!(end, b'h' | b'l'))
            {
                for key in params.split(|c| *c == b';') {
                    match key {
                        b"1049" if end == b'h' && !was_alt => self.primary = self.render(),
                        b"1005" | b"1006" | b"1015" | b"1016" => {
                            self.mouse = if end == b'h' {
                                std::str::from_utf8(key).unwrap().parse().unwrap()
                            } else {
                                0
                            }
                        }
                        _ => (),
                    }
                }
            }
        } else if let Some(osc) = data.strip_prefix(b"\x1b]") {
            if osc.starts_with(b"7501;") {
                self.status.receive(data, answers);
                return;
            }
            let osc = String::from_utf8_lossy(osc);
            let part = osc.trim_end_matches(['\x07', '\x1b', '\\']);
            if part.split(';').take(2).eq(["133", "A"]) {
                self.status.prompt();
            }
            query = part.ends_with(";?")
                || part.starts_with("1337;Report")
                || part.starts_with("1337;Capabilities");
            if let Some(url) = part
                .strip_prefix("7;file://")
                .and_then(|s| s.find('/').map(|i| &s[i..]))
            {
                self.directory = Some(
                    percent_encoding::percent_decode_str(url)
                        .decode_utf8_lossy()
                        .chars()
                        .take(2048)
                        .collect(),
                )
            }
        } else if data == b"\x1bc" {
            self.status = Default::default();
            self.mouse = 0;
            self.primary.clear()
        } else if data.starts_with(b"\x1bP$q") || data.starts_with(b"\x1bP+q") || data == b"\x1bZ" {
            query = true
        }
        // Synchronized updates affect rendering only. Don't delay the authoritative grid.
        if data != b"\x1b[?2026h" && data != b"\x1b[?2026l" {
            self.parser.advance(&mut self.term, data);
        }
        if was_alt && !self.term.mode().contains(Mode::ALT_SCREEN) {
            self.primary.clear()
        }
        for event in self.events.try_iter() {
            let answer = match event {
                Event::PtyWrite(s) => s,
                Event::TextAreaSizeRequest(f) => f(WindowSize {
                    num_cols: self.size.0,
                    num_lines: self.size.1,
                    cell_width: 8,
                    cell_height: 16,
                }),
                Event::ColorRequest(index, f) => f(if index == NamedColor::Background as usize {
                    Rgb {
                        r: 14,
                        g: 16,
                        b: 20,
                    }
                } else {
                    Rgb {
                        r: 220,
                        g: 225,
                        b: 230,
                    }
                }),
                _ => continue,
            };
            query = true;
            answers.extend(answer.as_bytes());
        }
        if !query {
            output.extend(data)
        }
    }
    // Hold incomplete UTF-8 and control sequences until we know if a reply is
    // required. A newly attached renderer must never receive half a control.
    pub fn feed(&mut self, chunk: &[u8]) -> (String, Vec<u8>) {
        let mut bytes = std::mem::take(&mut self.pending);
        bytes.extend(chunk);
        let mut input = &bytes[..];
        let mut output = Vec::with_capacity(input.len());
        let mut answers = vec![];
        while !input.is_empty() {
            let n = if input[0] == 27 {
                if input.len() < 2 {
                    break;
                }
                let end = match input[1] {
                    b'[' => input[2..]
                        .iter()
                        .position(|c| (0x40..=0x7e).contains(c) || *c == 27)
                        .map(|i| if input[i + 2] == 27 { i + 2 } else { i + 3 }),
                    b']' | b'P' | b'_' | b'^' | b'X' => {
                        input[2..].iter().enumerate().find_map(|(i, &b)| {
                            ((b == 7 && input[1] == b']')
                                || (b == b'\\' && input[i + 1] == 27)
                                || matches!(b, 24 | 26))
                            .then_some(i + 3)
                        })
                    }
                    0x20..=0x2f => input[2..].iter().position(|c| *c >= 0x30).map(|i| i + 3),
                    _ => Some(2),
                };
                let Some(n) = end else { break };
                n
            } else {
                let mut n = input.iter().position(|c| *c == 27).unwrap_or(input.len());
                if n == input.len()
                    && let Err(e) = std::str::from_utf8(input)
                    && e.error_len().is_none()
                {
                    n = e.valid_up_to();
                }
                if n == 0 {
                    break;
                }
                n
            };
            self.process(&input[..n], &mut output, &mut answers);
            input = &input[n..];
        }
        if input.len() <= 1024 * 1024 {
            self.pending.extend(input)
        }
        (String::from_utf8_lossy(&output).into_owned(), answers)
    }
    pub fn lines(&self, count: usize) -> Vec<String> {
        let grid = self.term.grid();
        let end = grid.screen_lines() as i32;
        let start = (end - count.min(grid.total_lines()) as i32).max(-(grid.history_size() as i32));
        (start..end)
            .map(|i| {
                let mut s = String::new();
                for c in 0..grid.columns() {
                    let cell = &grid[Line(i)][Column(c)];
                    if !cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                        s.push(cell.c);
                        if let Some(extra) = cell.zerowidth() {
                            s.extend(extra)
                        }
                    }
                }
                s.truncate(s.trim_end().len());
                s
            })
            .collect()
    }
    pub fn snapshot(&self) -> String {
        let mut s = String::new();
        if self.term.mode().contains(Mode::ALT_SCREEN) {
            s.push_str(&self.primary);
            s.push_str("\x1b[?1049h")
        }
        s.push_str(&self.render());
        s
    }
    fn render(&self) -> String {
        let grid = self.term.grid();
        let mut out = String::from("\x1b[0m\x1b[H");
        let mut wrap = false;
        let blank = Cell::default();
        let mut prev = &blank;
        for line in -(grid.history_size() as i32)..grid.screen_lines() as i32 {
            if line != -(grid.history_size() as i32) && !wrap {
                out.push_str("\r\n")
            }
            let row = &grid[Line(line)];
            wrap = row[Column(grid.columns() - 1)]
                .flags
                .contains(Flags::WRAPLINE);
            let len = if wrap {
                grid.columns()
            } else {
                (0..grid.columns())
                    .rev()
                    .find(|&c| row[Column(c)] != blank)
                    .map_or(0, |c| c + 1)
            };
            for col in 0..len {
                let cell = &row[Column(col)];
                if cell
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    continue;
                }
                if cell.hyperlink() != prev.hyperlink() {
                    out.push_str("\x1b]8;;");
                    if let Some(h) = cell.hyperlink() {
                        out.push_str(h.uri())
                    }
                    out.push_str("\x1b\\");
                }
                if cell.fg != prev.fg || cell.bg != prev.bg || cell.flags != prev.flags {
                    style(cell, &mut out)
                }
                out.push(cell.c);
                if let Some(extra) = cell.zerowidth() {
                    out.extend(extra)
                }
                prev = cell;
            }
        }
        if prev.hyperlink().is_some() {
            out.push_str("\x1b]8;;\x1b\\")
        }
        let cursor = &grid.cursor;
        style(&cursor.template, &mut out);
        let _ = write!(
            out,
            "\x1b[{};{}H",
            cursor.point.line.0 + 1,
            cursor.point.column.0 + 1
        );
        let modes = self.term.mode();
        for (mode, code) in [
            (Mode::APP_CURSOR, 1),
            (Mode::MOUSE_REPORT_CLICK, 1000),
            (Mode::MOUSE_DRAG, 1002),
            (Mode::MOUSE_MOTION, 1003),
            (Mode::FOCUS_IN_OUT, 1004),
            (Mode::BRACKETED_PASTE, 2004),
        ] {
            if modes.contains(mode) {
                let _ = write!(out, "\x1b[?{code}h");
            }
        }
        if modes.intersects(Mode::KITTY_KEYBOARD_PROTOCOL) {
            let flags = KeyboardModes::all()
                .iter()
                .filter(|flag| modes.contains(Mode::from(*flag)))
                .fold(0, |bits, flag| bits | flag.bits());
            let _ = write!(out, "\x1b[>{flags}u");
        }
        if self.mouse != 0 {
            let _ = write!(out, "\x1b[?{}h", self.mouse);
        }
        if !modes.contains(Mode::SHOW_CURSOR) {
            out.push_str("\x1b[?25l")
        }
        if modes.contains(Mode::APP_KEYPAD) {
            out.push_str("\x1b=")
        }
        out
    }
}
fn style(cell: &Cell, out: &mut String) {
    out.push_str("\x1b[0");
    for (f, n) in [
        (Flags::BOLD, 1),
        (Flags::DIM, 2),
        (Flags::ITALIC, 3),
        (Flags::ALL_UNDERLINES, 4),
        (Flags::INVERSE, 7),
        (Flags::HIDDEN, 8),
        (Flags::STRIKEOUT, 9),
    ] {
        if cell.flags.intersects(f) {
            let _ = write!(out, ";{n}");
        }
    }
    for (attr, color) in [(38, cell.fg), (48, cell.bg)] {
        match color {
            Color::Spec(rgb) => {
                let _ = write!(out, ";{attr};2;{};{};{}", rgb.r, rgb.g, rgb.b);
            }
            Color::Indexed(i) => {
                let _ = write!(out, ";{attr};5;{i}");
            }
            Color::Named(n) if (n as u32) < 16 => {
                let _ = write!(out, ";{attr};5;{}", n as u32);
            }
            _ => (),
        }
    }
    out.push('m')
}
