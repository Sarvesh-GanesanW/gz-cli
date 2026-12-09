//! A block of lines on stderr that a script redraws in place (a running
//! query's estimate), so stdout keeps only results. Off a terminal each
//! new block's first line is printed once instead, as a log would want.

use std::io::{IsTerminal, Write};

use ratatui::text::Line;
use unicode_width::UnicodeWidthStr;

use crate::sql::render;

pub struct StderrBlock {
    is_terminal: bool,
    /// Lines drawn last time, to move back over.
    drawn: usize,
    last_headline: Option<String>,
}

impl StderrBlock {
    pub fn new() -> Self {
        Self {
            is_terminal: std::io::stderr().is_terminal(),
            drawn: 0,
            last_headline: None,
        }
    }

    /// The terminal's width, or a wide default.
    pub fn width(&self) -> usize {
        crossterm::terminal::size()
            .map(|(cols, _)| cols as usize)
            .unwrap_or(120)
    }

    /// Replaces the block with `lines`.
    pub fn show(&mut self, lines: &[Line]) {
        let text = render::plain(lines);
        if !self.is_terminal {
            let headline = text.lines().next().unwrap_or_default().to_string();
            if !headline.is_empty() && self.last_headline.as_ref() != Some(&headline) {
                eprintln!("{headline}");
                self.last_headline = Some(headline);
            }
            return;
        }
        let width = self.width().max(1);
        let mut out = std::io::stderr().lock();
        let _ = write!(out, "{}", erase(self.drawn));
        let mut drawn = 0;
        for line in text.lines() {
            let _ = writeln!(out, "{}", cut(line, width - 1));
            drawn += 1;
        }
        let _ = out.flush();
        self.drawn = drawn;
    }

    /// Removes the block.
    pub fn clear(&mut self) {
        if self.is_terminal && self.drawn > 0 {
            eprint!("{}", erase(self.drawn));
        }
        self.drawn = 0;
        self.last_headline = None;
    }
}

/// Moves up over `lines` and clears to the end of the screen.
fn erase(lines: usize) -> String {
    if lines == 0 {
        return String::new();
    }
    format!("\x1b[{lines}F\x1b[J")
}

fn cut(line: &str, width: usize) -> String {
    let mut out = String::new();
    for ch in line.chars() {
        if out.width() + 1 > width {
            break;
        }
        out.push(ch);
    }
    out
}
