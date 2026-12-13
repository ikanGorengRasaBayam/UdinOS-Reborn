// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

#![no_std]

#[cfg(test)]
extern crate std;

pub mod bitmap_font;

const DEFAULT_COLOR: u8 = u8::MAX;
const MAX_CSI_PARAMS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellStyle {
    pub foreground: Option<u8>,
    pub background: Option<u8>,
    pub bold: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirtyRect {
    pub min_x: u32,
    pub min_y: u32,
    pub max_x: u32,
    pub max_y: u32,
}

pub struct DirtyRegion {
    width: u32,
    height: u32,
    rect: Option<DirtyRect>,
}

impl DirtyRegion {
    pub const fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            rect: None,
        }
    }

    pub fn include(&mut self, x: u32, y: u32, width: u32, height: u32) {
        let max_x = x.saturating_add(width).min(self.width);
        let max_y = y.saturating_add(height).min(self.height);
        if x >= max_x || y >= max_y {
            return;
        }
        let next = DirtyRect {
            min_x: x,
            min_y: y,
            max_x,
            max_y,
        };
        self.rect = Some(match self.rect {
            Some(current) => DirtyRect {
                min_x: current.min_x.min(next.min_x),
                min_y: current.min_y.min(next.min_y),
                max_x: current.max_x.max(next.max_x),
                max_y: current.max_y.max(next.max_y),
            },
            None => next,
        });
    }

    pub const fn rect(&self) -> Option<DirtyRect> {
        self.rect
    }

    pub fn take(&mut self) -> Option<DirtyRect> {
        self.rect.take()
    }
}

#[derive(Clone, Copy)]
struct Cell {
    byte: u8,
    foreground: u8,
    background: u8,
    bold: bool,
}

impl Cell {
    const fn blank(foreground: u8, background: u8, bold: bool) -> Self {
        Self {
            byte: b' ',
            foreground,
            background,
            bold,
        }
    }

    const fn default_blank() -> Self {
        Self::blank(DEFAULT_COLOR, DEFAULT_COLOR, false)
    }
}

#[derive(Clone, Copy)]
struct CsiParser {
    parameters: [u16; MAX_CSI_PARAMS],
    count: usize,
    invalid: bool,
}

impl CsiParser {
    const fn new() -> Self {
        Self {
            parameters: [0; MAX_CSI_PARAMS],
            count: 1,
            invalid: false,
        }
    }

    fn push_digit(&mut self, digit: u8) {
        let index = self.count - 1;
        self.parameters[index] = self.parameters[index]
            .saturating_mul(10)
            .saturating_add(u16::from(digit - b'0'));
    }

    fn push_separator(&mut self) {
        if self.count == MAX_CSI_PARAMS {
            self.invalid = true;
        } else {
            self.count += 1;
        }
    }
}

#[derive(Clone, Copy)]
enum AnsiState {
    Ground,
    Escape,
    Csi(CsiParser),
}

pub struct TextBuffer<
    const MAX_COLUMNS: usize,
    const MAX_ROWS: usize,
    const MAX_HISTORY_LINES: usize,
> {
    lines: [[Cell; MAX_COLUMNS]; MAX_HISTORY_LINES],
    columns: usize,
    rows: usize,
    first_line: usize,
    line_count: usize,
    cursor_line: usize,
    cursor_column: usize,
    scrollback_offset: usize,
    foreground: u8,
    background: u8,
    bold: bool,
    ansi_state: AnsiState,
}

impl<const MAX_COLUMNS: usize, const MAX_ROWS: usize, const MAX_HISTORY_LINES: usize>
    TextBuffer<MAX_COLUMNS, MAX_ROWS, MAX_HISTORY_LINES>
{
    pub const fn new() -> Self {
        assert!(MAX_COLUMNS > 0 && MAX_ROWS > 0 && MAX_HISTORY_LINES >= MAX_ROWS);
        Self {
            lines: [[Cell::default_blank(); MAX_COLUMNS]; MAX_HISTORY_LINES],
            columns: MAX_COLUMNS,
            rows: MAX_ROWS,
            first_line: 0,
            line_count: 1,
            cursor_line: 0,
            cursor_column: 0,
            scrollback_offset: 0,
            foreground: DEFAULT_COLOR,
            background: DEFAULT_COLOR,
            bold: false,
            ansi_state: AnsiState::Ground,
        }
    }

    pub fn resize(&mut self, columns: usize, rows: usize) -> bool {
        if columns == 0 || rows == 0 || columns > MAX_COLUMNS || rows > MAX_ROWS {
            return false;
        }
        self.columns = columns;
        self.rows = rows;
        self.clear();
        true
    }

    pub fn clear(&mut self) {
        self.foreground = DEFAULT_COLOR;
        self.background = DEFAULT_COLOR;
        self.bold = false;
        self.clear_display();
        self.ansi_state = AnsiState::Ground;
    }

    fn clear_display(&mut self) {
        let blank = self.blank_cell();
        for line in &mut self.lines {
            line.fill(blank);
        }
        self.first_line = 0;
        self.line_count = 1;
        self.cursor_line = 0;
        self.cursor_column = 0;
        self.scrollback_offset = 0;
    }

    pub const fn columns(&self) -> usize {
        self.columns
    }

    pub const fn rows(&self) -> usize {
        self.rows
    }

    pub const fn is_scrolled_back(&self) -> bool {
        self.scrollback_offset != 0
    }

    pub const fn scrollback_offset(&self) -> usize {
        self.scrollback_offset
    }

    pub fn cursor(&self) -> Option<(usize, usize)> {
        if self.is_scrolled_back() {
            return None;
        }
        let visible_start = self.visible_start_line();
        let cursor_distance = self.cursor_distance();
        let row = cursor_distance.checked_sub(visible_start)?;
        (row < self.rows).then_some((self.cursor_column, row))
    }

    pub fn cell(&self, column: usize, row: usize) -> Option<u8> {
        self.cell_at(column, row).map(|cell| cell.byte)
    }

    pub fn cell_style(&self, column: usize, row: usize) -> Option<CellStyle> {
        self.cell_at(column, row).map(|cell| CellStyle {
            foreground: (cell.foreground != DEFAULT_COLOR).then_some(cell.foreground),
            background: (cell.background != DEFAULT_COLOR).then_some(cell.background),
            bold: cell.bold,
        })
    }

    fn cell_at(&self, column: usize, row: usize) -> Option<Cell> {
        if column >= self.columns || row >= self.rows {
            return None;
        }
        let first_visible_line = self
            .visible_start_line()
            .saturating_sub(self.scrollback_offset);
        let line = first_visible_line + row;
        if line >= self.line_count {
            return Some(self.blank_cell());
        }
        let slot = (self.first_line + line) % MAX_HISTORY_LINES;
        Some(self.lines[slot][column])
    }

    pub fn scroll_up(&mut self, lines: usize) -> bool {
        let maximum_offset = self.line_count.saturating_sub(self.rows);
        let new_offset = self
            .scrollback_offset
            .saturating_add(lines)
            .min(maximum_offset);
        let changed = new_offset != self.scrollback_offset;
        self.scrollback_offset = new_offset;
        changed
    }

    pub fn scroll_down(&mut self, lines: usize) -> bool {
        let new_offset = self.scrollback_offset.saturating_sub(lines);
        let changed = new_offset != self.scrollback_offset;
        self.scrollback_offset = new_offset;
        changed
    }

    pub fn write_str(&mut self, text: &str) -> bool {
        let mut redraw_all = false;
        for byte in text.bytes() {
            redraw_all |= self.write_byte(byte);
        }
        redraw_all
    }

    pub fn write_byte(&mut self, byte: u8) -> bool {
        let was_scrolled_back = self.scrollback_offset != 0;
        self.scrollback_offset = 0;
        let redraw_all = match self.ansi_state {
            AnsiState::Ground if byte == 0x1b => {
                self.ansi_state = AnsiState::Escape;
                false
            }
            AnsiState::Ground => self.write_ground_byte(byte),
            AnsiState::Escape => {
                self.ansi_state = AnsiState::Ground;
                match byte {
                    b'[' => {
                        self.ansi_state = AnsiState::Csi(CsiParser::new());
                        false
                    }
                    b'c' => {
                        self.clear();
                        true
                    }
                    _ => false,
                }
            }
            AnsiState::Csi(mut parser) => match byte {
                b'0'..=b'9' if !parser.invalid => {
                    parser.push_digit(byte);
                    self.ansi_state = AnsiState::Csi(parser);
                    false
                }
                b';' if !parser.invalid => {
                    parser.push_separator();
                    self.ansi_state = AnsiState::Csi(parser);
                    false
                }
                0x40..=0x7e => {
                    self.ansi_state = AnsiState::Ground;
                    if parser.invalid {
                        false
                    } else {
                        self.execute_csi(byte, &parser.parameters[..parser.count])
                    }
                }
                0x1b => {
                    self.ansi_state = AnsiState::Escape;
                    false
                }
                _ => {
                    parser.invalid = true;
                    self.ansi_state = AnsiState::Csi(parser);
                    false
                }
            },
        };
        was_scrolled_back || redraw_all
    }

    fn write_ground_byte(&mut self, byte: u8) -> bool {
        match byte {
            b'\n' => self.newline(),
            b'\r' => {
                self.cursor_column = 0;
                false
            }
            b'\t' => {
                let spaces = 4 - self.cursor_column % 4;
                let mut redraw_all = false;
                for _ in 0..spaces {
                    redraw_all |= self.put_printable(b' ');
                }
                redraw_all
            }
            0x08 | 0x7f => {
                self.backspace();
                false
            }
            0x20..=0x7e => self.put_printable(byte),
            _ => false,
        }
    }

    fn execute_csi(&mut self, final_byte: u8, parameters: &[u16]) -> bool {
        match final_byte {
            b'm' => {
                self.apply_sgr(parameters);
                false
            }
            b'J' => self.erase_display(parameters.first().copied().unwrap_or(0)),
            b'K' => {
                self.erase_line(parameters.first().copied().unwrap_or(0));
                false
            }
            b'H' | b'f' => self.position_cursor(
                Self::csi_coordinate(parameters.first().copied().unwrap_or(0)),
                Self::csi_coordinate(parameters.get(1).copied().unwrap_or(0)),
            ),
            b'A' | b'B' | b'C' | b'D' => {
                let amount = Self::csi_count(parameters.first().copied().unwrap_or(0));
                let (column, row) = self.cursor().unwrap_or((0, 0));
                let (column, row) = match final_byte {
                    b'A' => (column, row.saturating_sub(amount)),
                    b'B' => (column, row.saturating_add(amount).min(self.rows - 1)),
                    b'C' => (column.saturating_add(amount).min(self.columns - 1), row),
                    b'D' => (column.saturating_sub(amount), row),
                    _ => unreachable!(),
                };
                self.position_cursor(row, column)
            }
            b'G' => {
                let (_, row) = self.cursor().unwrap_or((0, 0));
                self.position_cursor(
                    row,
                    Self::csi_coordinate(parameters.first().copied().unwrap_or(0)),
                )
            }
            b'd' => {
                let (column, _) = self.cursor().unwrap_or((0, 0));
                self.position_cursor(
                    Self::csi_coordinate(parameters.first().copied().unwrap_or(0)),
                    column,
                )
            }
            _ => false,
        }
    }

    fn csi_coordinate(parameter: u16) -> usize {
        usize::from(parameter.saturating_sub(1))
    }

    fn csi_count(parameter: u16) -> usize {
        usize::from(parameter.max(1))
    }

    fn position_cursor(&mut self, row: usize, column: usize) -> bool {
        let row = row.min(self.rows - 1);
        let column = column.min(self.columns - 1);
        let target_line = self.visible_start_line() + row;
        let mut redraw_all = false;
        while self.line_count <= target_line {
            self.cursor_line = (self.first_line + self.line_count - 1) % MAX_HISTORY_LINES;
            self.cursor_column = 0;
            redraw_all |= self.append_line();
        }
        self.cursor_line = (self.first_line + target_line) % MAX_HISTORY_LINES;
        self.cursor_column = column;
        self.scrollback_offset = 0;
        redraw_all
    }

    fn visible_start_line(&self) -> usize {
        self.line_count.saturating_sub(self.rows)
    }

    fn cursor_distance(&self) -> usize {
        (self.cursor_line + MAX_HISTORY_LINES - self.first_line) % MAX_HISTORY_LINES
    }

    fn apply_sgr(&mut self, parameters: &[u16]) {
        let mut index = 0;
        while index < parameters.len() {
            let parameter = parameters[index];
            if parameter == 38 || parameter == 48 {
                let values_to_skip = match parameters.get(index + 1) {
                    Some(5) => 3,
                    Some(2) => 5,
                    _ => 1,
                };
                index = index.saturating_add(values_to_skip).min(parameters.len());
                continue;
            }
            match parameter {
                0 => {
                    self.foreground = DEFAULT_COLOR;
                    self.background = DEFAULT_COLOR;
                    self.bold = false;
                }
                1 => self.bold = true,
                22 => self.bold = false,
                30..=37 => self.foreground = (parameter - 30) as u8,
                39 => self.foreground = DEFAULT_COLOR,
                40..=47 => self.background = (parameter - 40) as u8,
                49 => self.background = DEFAULT_COLOR,
                90..=97 => self.foreground = (parameter - 90 + 8) as u8,
                100..=107 => self.background = (parameter - 100 + 8) as u8,
                _ => {}
            }
            index += 1;
        }
    }

    fn erase_line(&mut self, mode: u16) {
        let range = match mode {
            0 => self.cursor_column.min(self.columns)..self.columns,
            1 => 0..self.cursor_column.saturating_add(1).min(self.columns),
            2 => 0..self.columns,
            _ => return,
        };
        let blank = self.blank_cell();
        self.lines[self.cursor_line][range].fill(blank);
    }

    fn erase_display(&mut self, mode: u16) -> bool {
        if mode == 2 {
            self.clear_display();
            return true;
        }
        let cursor_distance =
            (self.cursor_line + MAX_HISTORY_LINES - self.first_line) % MAX_HISTORY_LINES;
        let first_visible_line = self.line_count.saturating_sub(self.rows);
        let blank = self.blank_cell();
        match mode {
            0 => {
                for line in cursor_distance..self.line_count {
                    let slot = (self.first_line + line) % MAX_HISTORY_LINES;
                    let start = if line == cursor_distance {
                        self.cursor_column.min(self.columns)
                    } else {
                        0
                    };
                    self.lines[slot][start..].fill(blank);
                }
            }
            1 => {
                for line in first_visible_line..=cursor_distance {
                    let slot = (self.first_line + line) % MAX_HISTORY_LINES;
                    let end = if line == cursor_distance {
                        self.cursor_column.saturating_add(1).min(self.columns)
                    } else {
                        self.columns
                    };
                    self.lines[slot][..end].fill(blank);
                }
            }
            _ => {}
        }
        false
    }

    fn blank_cell(&self) -> Cell {
        Cell::blank(self.foreground, self.background, self.bold)
    }

    fn put_printable(&mut self, byte: u8) -> bool {
        self.lines[self.cursor_line][self.cursor_column] = Cell {
            byte,
            foreground: self.foreground,
            background: self.background,
            bold: self.bold,
        };
        self.cursor_column += 1;
        if self.cursor_column == self.columns {
            self.newline()
        } else {
            false
        }
    }

    fn backspace(&mut self) {
        if self.cursor_column == 0 {
            let cursor_distance = self.cursor_distance();
            if cursor_distance == 0 {
                return;
            }
            let cursor_was_last = cursor_distance + 1 == self.line_count;
            self.cursor_line = (self.cursor_line + MAX_HISTORY_LINES - 1) % MAX_HISTORY_LINES;
            if cursor_was_last {
                self.line_count = cursor_distance;
            }
            self.cursor_column = self.columns;
        }
        self.cursor_column -= 1;
        self.lines[self.cursor_line][self.cursor_column] = self.blank_cell();
    }

    fn newline(&mut self) -> bool {
        if self.cursor_distance() + 1 < self.line_count {
            self.cursor_line = (self.cursor_line + 1) % MAX_HISTORY_LINES;
            self.cursor_column = 0;
            self.scrollback_offset = 0;
            return false;
        }
        self.append_line()
    }

    fn append_line(&mut self) -> bool {
        let redraw_all = self.scrollback_offset != 0 || self.line_count >= self.rows;
        let next_line = (self.cursor_line + 1) % MAX_HISTORY_LINES;
        if self.line_count == MAX_HISTORY_LINES {
            self.first_line = (self.first_line + 1) % MAX_HISTORY_LINES;
        } else {
            self.line_count += 1;
        }
        self.cursor_line = next_line;
        let blank = self.blank_cell();
        self.lines[next_line].fill(blank);
        self.cursor_column = 0;
        self.scrollback_offset = 0;
        redraw_all
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineInputAction {
    Ignored,
    Echo(u8),
    Submitted,
    EndOfFile,
    LineFull,
    QueueFull,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineQueueError {
    OutputTooSmall { required: usize },
}

pub struct LineDiscipline<const MAX_LINE_BYTES: usize, const QUEUE_LINES: usize> {
    edit_buffer: [u8; MAX_LINE_BYTES],
    edit_length: usize,
    overflow_reported: bool,
    completed_lines: [[u8; MAX_LINE_BYTES]; QUEUE_LINES],
    completed_lengths: [usize; QUEUE_LINES],
    queue_head: usize,
    queue_tail: usize,
    queue_length: usize,
}

impl<const MAX_LINE_BYTES: usize, const QUEUE_LINES: usize>
    LineDiscipline<MAX_LINE_BYTES, QUEUE_LINES>
{
    pub const fn new() -> Self {
        assert!(MAX_LINE_BYTES > 0 && QUEUE_LINES > 0);
        Self {
            edit_buffer: [0; MAX_LINE_BYTES],
            edit_length: 0,
            overflow_reported: false,
            completed_lines: [[0; MAX_LINE_BYTES]; QUEUE_LINES],
            completed_lengths: [0; QUEUE_LINES],
            queue_head: 0,
            queue_tail: 0,
            queue_length: 0,
        }
    }

    pub fn feed(&mut self, byte: u8) -> LineInputAction {
        match byte {
            b'\n' | b'\r' => self.submit_line(),
            0x04 if self.edit_length == 0 => LineInputAction::EndOfFile,
            0x08 | 0x7f => {
                if self.edit_length == 0 {
                    return LineInputAction::Ignored;
                }
                self.edit_length -= 1;
                self.overflow_reported = false;
                LineInputAction::Echo(0x08)
            }
            b'\t' => self.insert(b' '),
            0x20..=0x7e => self.insert(byte),
            _ => LineInputAction::Ignored,
        }
    }

    pub fn pop_line(&mut self, output: &mut [u8]) -> Result<Option<usize>, LineQueueError> {
        if self.queue_length == 0 {
            return Ok(None);
        }
        let length = self.completed_lengths[self.queue_head];
        if output.len() < length {
            return Err(LineQueueError::OutputTooSmall { required: length });
        }
        output[..length].copy_from_slice(&self.completed_lines[self.queue_head][..length]);
        self.queue_head = (self.queue_head + 1) % QUEUE_LINES;
        self.queue_length -= 1;
        Ok(Some(length))
    }

    fn insert(&mut self, byte: u8) -> LineInputAction {
        if self.edit_length == MAX_LINE_BYTES {
            if self.overflow_reported {
                return LineInputAction::Ignored;
            }
            self.overflow_reported = true;
            return LineInputAction::LineFull;
        }
        self.edit_buffer[self.edit_length] = byte;
        self.edit_length += 1;
        LineInputAction::Echo(byte)
    }

    fn submit_line(&mut self) -> LineInputAction {
        if self.queue_length == QUEUE_LINES {
            return LineInputAction::QueueFull;
        }
        self.completed_lines[self.queue_tail][..self.edit_length]
            .copy_from_slice(&self.edit_buffer[..self.edit_length]);
        self.completed_lengths[self.queue_tail] = self.edit_length;
        self.queue_tail = (self.queue_tail + 1) % QUEUE_LINES;
        self.queue_length += 1;
        self.edit_length = 0;
        self.overflow_reported = false;
        LineInputAction::Submitted
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DirtyRect, DirtyRegion, LineDiscipline, LineInputAction, LineQueueError, TextBuffer,
    };

    #[test]
    fn dirty_region_unions_rectangles_and_clips_to_screen() {
        let mut dirty = DirtyRegion::new(100, 80);
        dirty.include(10, 12, 20, 15);
        dirty.include(25, 4, 90, 12);
        assert_eq!(
            dirty.rect(),
            Some(DirtyRect {
                min_x: 10,
                min_y: 4,
                max_x: 100,
                max_y: 27,
            })
        );
    }

    #[test]
    fn dirty_region_clips_originating_beyond_right_and_bottom() {
        let mut dirty = DirtyRegion::new(40, 30);
        dirty.include(35, 25, 20, 20);
        assert_eq!(
            dirty.rect(),
            Some(DirtyRect {
                min_x: 35,
                min_y: 25,
                max_x: 40,
                max_y: 30,
            })
        );
    }

    #[test]
    fn dirty_region_take_resets_and_empty_or_outside_rectangles_are_noops() {
        let mut dirty = DirtyRegion::new(20, 10);
        assert_eq!(dirty.take(), None);
        dirty.include(20, 0, 1, 1);
        dirty.include(0, 10, 1, 1);
        dirty.include(2, 2, 0, 4);
        assert_eq!(dirty.take(), None);
        dirty.include(1, 1, 4, 3);
        assert_eq!(
            dirty.take(),
            Some(DirtyRect {
                min_x: 1,
                min_y: 1,
                max_x: 5,
                max_y: 4,
            })
        );
        assert_eq!(dirty.rect(), None);
    }

    #[test]
    fn dirty_region_clips_overflowing_extents_without_wrapping() {
        let mut dirty = DirtyRegion::new(u32::MAX, u32::MAX);
        dirty.include(u32::MAX - 2, u32::MAX - 3, 10, 10);
        assert_eq!(
            dirty.rect(),
            Some(DirtyRect {
                min_x: u32::MAX - 2,
                min_y: u32::MAX - 3,
                max_x: u32::MAX,
                max_y: u32::MAX,
            })
        );
    }

    #[test]
    fn writes_tabs_newlines_and_backspace() {
        let mut buffer = TextBuffer::<8, 3, 8>::new();
        assert!(!buffer.write_str("a\tb"));
        assert_eq!(buffer.cell(0, 0), Some(b'a'));
        assert_eq!(buffer.cell(1, 0), Some(b' '));
        assert_eq!(buffer.cell(2, 0), Some(b' '));
        assert_eq!(buffer.cell(3, 0), Some(b' '));
        assert_eq!(buffer.cell(4, 0), Some(b'b'));
        assert_eq!(buffer.cursor(), Some((5, 0)));

        buffer.write_byte(0x08);
        assert_eq!(buffer.cell(4, 0), Some(b' '));
        assert_eq!(buffer.cursor(), Some((4, 0)));
        buffer.write_byte(b'\n');
        assert_eq!(buffer.cursor(), Some((0, 1)));
    }

    #[test]
    fn wraps_and_scrolls_visible_rows() {
        let mut buffer = TextBuffer::<4, 2, 4>::new();
        assert!(!buffer.write_str("abcd"));
        assert_eq!(buffer.cursor(), Some((0, 1)));
        assert!(buffer.write_str("efgh"));
        assert_eq!(buffer.cursor(), Some((0, 1)));
        assert_eq!(buffer.cell(0, 0), Some(b'e'));
        assert_eq!(buffer.cell(1, 0), Some(b'f'));
        assert_eq!(buffer.cell(2, 0), Some(b'g'));
        assert_eq!(buffer.cell(3, 0), Some(b'h'));
        assert!(!buffer.write_byte(b'i'));
        assert_eq!(buffer.cell(0, 1), Some(b'i'));
    }

    #[test]
    fn ansi_sgr_changes_cell_colors_and_reset_restores_defaults() {
        let mut buffer = TextBuffer::<16, 2, 4>::new();
        buffer.write_str("\x1b[3");
        buffer.write_str("1mred\x1b[1;44mb\x1b[0m!");

        assert_eq!(buffer.cell(0, 0), Some(b'r'));
        assert_eq!(
            buffer.cell_style(0, 0),
            Some(super::CellStyle {
                foreground: Some(1),
                background: None,
                bold: false,
            })
        );
        assert_eq!(
            buffer.cell_style(3, 0),
            Some(super::CellStyle {
                foreground: Some(1),
                background: Some(4),
                bold: true,
            })
        );
        assert_eq!(
            buffer.cell_style(4, 0),
            Some(super::CellStyle {
                foreground: None,
                background: None,
                bold: false,
            })
        );
    }

    #[test]
    fn ansi_erase_line_and_clear_screen_apply_without_displaying_sequences() {
        let mut buffer = TextBuffer::<8, 2, 4>::new();
        buffer.write_str("\x1b[31;44mred\x1b[2K");
        assert_eq!(buffer.cell(0, 0), Some(b' '));
        assert_eq!(buffer.cell(2, 0), Some(b' '));
        assert_eq!(buffer.cursor(), Some((3, 0)));
        assert!(buffer.write_str("\x1b[2J"));
        assert_eq!(buffer.cursor(), Some((0, 0)));
        assert_eq!(buffer.cell(0, 0), Some(b' '));
        assert_eq!(buffer.cell_style(0, 0).unwrap().foreground, Some(1));
        assert_eq!(buffer.cell_style(0, 1).unwrap().background, Some(4));
        buffer.write_byte(b'x');
        assert_eq!(buffer.cell(0, 0), Some(b'x'));
        assert_eq!(buffer.cell_style(0, 0).unwrap().foreground, Some(1));
    }

    #[test]
    fn ansi_cursor_addressing_moves_and_overwrites_without_dropping_history() {
        let mut buffer = TextBuffer::<8, 3, 6>::new();
        buffer.write_str("one\ntwo\nthree");

        buffer.write_str("\x1b[2;2HX\x1b[AY");

        assert_eq!(buffer.cell(0, 0), Some(b'o'));
        assert_eq!(buffer.cell(2, 0), Some(b'Y'));
        assert_eq!(buffer.cell(0, 1), Some(b't'));
        assert_eq!(buffer.cell(1, 1), Some(b'X'));
        assert_eq!(buffer.cell(2, 1), Some(b'o'));
        assert_eq!(buffer.cell(0, 2), Some(b't'));
        assert_eq!(buffer.cell(4, 2), Some(b'e'));
        assert_eq!(buffer.cursor(), Some((3, 0)));

        buffer.write_byte(b'\n');
        assert_eq!(buffer.cursor(), Some((0, 1)));
        assert_eq!(buffer.cell(0, 2), Some(b't'));
    }

    #[test]
    fn ansi_cursor_addressing_defaults_clamps_and_extends_visible_rows() {
        let mut buffer = TextBuffer::<8, 4, 4>::new();
        buffer.write_str("one\ntwo");
        buffer.write_str("\x1b[4;2H");

        assert_eq!(buffer.cell(0, 0), Some(b'o'));
        assert_eq!(buffer.cell(0, 1), Some(b't'));
        assert_eq!(buffer.cursor(), Some((1, 3)));
        buffer.write_byte(b'z');
        assert_eq!(buffer.cell(1, 3), Some(b'z'));

        buffer.write_str("\x1b[H");
        assert_eq!(buffer.cursor(), Some((0, 0)));
        buffer.write_str("\x1b[999;999H");
        assert_eq!(buffer.cursor(), Some((7, 3)));
        buffer.write_str("\x1b[A\x1b[999B\x1b[999D\x1b[999C");
        assert_eq!(buffer.cursor(), Some((7, 3)));
        buffer.write_str("\x1b[2;H");
        assert_eq!(buffer.cursor(), Some((0, 1)));
        buffer.write_str("\x1b[3;4f\x1b[2G\x1b[2d");
        assert_eq!(buffer.cursor(), Some((1, 1)));
    }

    #[test]
    fn unsupported_extended_colors_do_not_apply_payload_as_sgr_parameters() {
        let mut buffer = TextBuffer::<8, 2, 4>::new();
        buffer.write_str("\x1b[38;5;1mX\x1b[48;5;1mY\x1b[38;5;1;1mZ");

        assert_eq!(buffer.cell_style(0, 0).unwrap().foreground, None);
        assert!(!buffer.cell_style(0, 0).unwrap().bold);
        assert_eq!(buffer.cell_style(1, 0).unwrap().background, None);
        assert!(!buffer.cell_style(1, 0).unwrap().bold);
        assert!(buffer.cell_style(2, 0).unwrap().bold);
        assert_eq!(buffer.cell_style(2, 0).unwrap().foreground, None);
    }

    #[test]
    fn malformed_ansi_sequences_are_discarded_and_parser_recovers() {
        let mut buffer = TextBuffer::<8, 2, 4>::new();
        buffer.write_str("\x1b[1;2;3;4;5mX");

        assert_eq!(buffer.cell(0, 0), Some(b'X'));
        assert_eq!(buffer.cell(1, 0), Some(b' '));
        assert_eq!(buffer.cell_style(0, 0).unwrap().foreground, None);
        assert!(!buffer.cell_style(0, 0).unwrap().bold);
    }

    #[test]
    fn scrollback_navigates_history_and_hides_the_live_cursor() {
        let mut buffer = TextBuffer::<4, 2, 4>::new();
        buffer.write_str("abcd");
        buffer.write_str("efgh");

        assert!(buffer.scroll_up(1));
        assert_eq!(buffer.scrollback_offset(), 1);
        assert_eq!(buffer.cursor(), None);
        assert_eq!(buffer.cell(0, 0), Some(b'a'));
        assert_eq!(buffer.cell(0, 1), Some(b'e'));
        assert!(!buffer.scroll_up(1));

        assert!(buffer.scroll_down(1));
        assert_eq!(buffer.scrollback_offset(), 0);
        assert_eq!(buffer.cell(0, 0), Some(b'e'));
        assert_eq!(buffer.cell(0, 1), Some(b' '));
        assert_eq!(buffer.cursor(), Some((0, 1)));
        assert!(!buffer.scroll_down(1));
    }

    #[test]
    fn history_ring_discards_oldest_lines_and_keeps_order() {
        let mut buffer = TextBuffer::<2, 2, 3>::new();
        buffer.write_str("a\nb\nc\nd");

        assert_eq!(buffer.cell(0, 0), Some(b'c'));
        assert_eq!(buffer.cell(0, 1), Some(b'd'));
        assert!(buffer.scroll_up(1));
        assert_eq!(buffer.cell(0, 0), Some(b'b'));
        assert_eq!(buffer.cell(0, 1), Some(b'c'));
    }

    #[test]
    fn new_output_returns_to_live_view() {
        let mut buffer = TextBuffer::<4, 2, 4>::new();
        buffer.write_str("abcd");
        buffer.write_str("efgh");
        buffer.scroll_up(1);

        assert!(buffer.write_byte(b'x'));
        assert_eq!(buffer.scrollback_offset(), 0);
        assert_eq!(buffer.cell(0, 0), Some(b'e'));
        assert_eq!(buffer.cell(0, 1), Some(b'x'));
        assert_eq!(buffer.cursor(), Some((1, 1)));
    }

    #[test]
    fn resize_rejects_invalid_dimensions_and_clears_contents() {
        let mut buffer = TextBuffer::<6, 4, 8>::new();
        buffer.write_str("data");
        assert!(!buffer.resize(7, 2));
        assert!(!buffer.resize(0, 2));
        assert!(buffer.resize(3, 2));
        assert_eq!(buffer.columns(), 3);
        assert_eq!(buffer.rows(), 2);
        assert_eq!(buffer.cursor(), Some((0, 0)));
        assert_eq!(buffer.cell(0, 0), Some(b' '));
        assert_eq!(buffer.cell(3, 0), None);
    }

    #[test]
    fn line_discipline_edits_and_submits_only_on_enter() {
        let mut tty = LineDiscipline::<8, 2>::new();
        let mut output = [0; 8];
        assert_eq!(tty.feed(b'h'), LineInputAction::Echo(b'h'));
        assert_eq!(tty.feed(b'i'), LineInputAction::Echo(b'i'));
        assert_eq!(tty.pop_line(&mut output), Ok(None));
        assert_eq!(tty.feed(0x08), LineInputAction::Echo(0x08));
        assert_eq!(tty.feed(b'!'), LineInputAction::Echo(b'!'));
        assert_eq!(tty.feed(b'\n'), LineInputAction::Submitted);
        assert_eq!(tty.pop_line(&mut output), Ok(Some(2)));
        assert_eq!(&output[..2], b"h!");
        assert_eq!(tty.pop_line(&mut output), Ok(None));
        assert_eq!(tty.feed(b'\n'), LineInputAction::Submitted);
        assert_eq!(tty.pop_line(&mut output), Ok(Some(0)));
    }

    #[test]
    fn line_limit_reports_overflow_and_backspace_recovers() {
        let mut tty = LineDiscipline::<3, 2>::new();
        let mut output = [0; 3];
        assert_eq!(tty.feed(b'a'), LineInputAction::Echo(b'a'));
        assert_eq!(tty.feed(b'b'), LineInputAction::Echo(b'b'));
        assert_eq!(tty.feed(b'c'), LineInputAction::Echo(b'c'));
        assert_eq!(tty.feed(b'd'), LineInputAction::LineFull);
        assert_eq!(tty.feed(b'e'), LineInputAction::Ignored);
        assert_eq!(tty.feed(0x08), LineInputAction::Echo(0x08));
        assert_eq!(tty.feed(b'd'), LineInputAction::Echo(b'd'));
        assert_eq!(tty.feed(b'\n'), LineInputAction::Submitted);
        assert_eq!(tty.pop_line(&mut output), Ok(Some(3)));
        assert_eq!(&output, b"abd");
    }

    #[test]
    fn bounded_submission_queue_preserves_line_until_space_is_available() {
        let mut tty = LineDiscipline::<4, 1>::new();
        let mut output = [0; 4];
        assert_eq!(tty.feed(b'a'), LineInputAction::Echo(b'a'));
        assert_eq!(tty.feed(b'\n'), LineInputAction::Submitted);
        assert_eq!(tty.feed(b'b'), LineInputAction::Echo(b'b'));
        assert_eq!(tty.feed(b'\n'), LineInputAction::QueueFull);
        assert_eq!(tty.pop_line(&mut output), Ok(Some(1)));
        assert_eq!(&output[..1], b"a");
        assert_eq!(tty.feed(b'\n'), LineInputAction::Submitted);
        assert_eq!(tty.pop_line(&mut output), Ok(Some(1)));
        assert_eq!(&output[..1], b"b");
    }

    #[test]
    fn undersized_output_does_not_consume_a_submitted_line() {
        let mut tty = LineDiscipline::<4, 1>::new();
        assert_eq!(tty.feed(b'a'), LineInputAction::Echo(b'a'));
        assert_eq!(tty.feed(b'b'), LineInputAction::Echo(b'b'));
        assert_eq!(tty.feed(b'c'), LineInputAction::Echo(b'c'));
        assert_eq!(tty.feed(b'\n'), LineInputAction::Submitted);

        assert_eq!(
            tty.pop_line(&mut [0; 2]),
            Err(LineQueueError::OutputTooSmall { required: 3 })
        );
        let mut output = [0; 4];
        assert_eq!(tty.pop_line(&mut output), Ok(Some(3)));
        assert_eq!(&output[..3], b"abc");
    }

    #[test]
    fn tab_is_inserted_as_one_editable_space_and_empty_backspace_is_ignored() {
        let mut tty = LineDiscipline::<4, 1>::new();
        let mut output = [0; 4];
        assert_eq!(tty.feed(0x08), LineInputAction::Ignored);
        assert_eq!(tty.feed(b'\t'), LineInputAction::Echo(b' '));
        assert_eq!(tty.feed(b'x'), LineInputAction::Echo(b'x'));
        assert_eq!(tty.feed(b'\n'), LineInputAction::Submitted);
        assert_eq!(tty.pop_line(&mut output), Ok(Some(2)));
        assert_eq!(&output[..2], b" x");
    }
}
