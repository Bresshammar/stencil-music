//! 80-column score cells and the UTF-8 ANSI export.
//!
//! A cell color is a 32-bit COLORREF, `0x00BBGGRR`. The ANSI export writes
//! that color as 24-bit SGR.

/// Packs red, green, and blue into a COLORREF.
pub const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    (r & 0xFF) | ((g & 0xFF) << 8) | ((b & 0xFF) << 16)
}

#[derive(Clone, Copy)]
pub struct Cell {
    pub ch: char,
    pub fg: u32,
    pub bg: u32,
}

pub struct Screen {
    pub width: u32,
    pub height: u32,
    pub cells: Vec<Cell>,
}

impl Screen {
    pub fn new(width: u32, height: u32) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        let n = (width as usize).checked_mul(height as usize)?;
        let cells = vec![
            Cell {
                ch: ' ',
                fg: rgb(192, 192, 192),
                bg: rgb(0, 0, 0),
            };
            n
        ];
        Some(Self {
            width,
            height,
            cells,
        })
    }

    pub fn cell_mut(&mut self, row: u32, col: u32) -> Option<&mut Cell> {
        if row >= self.height || col >= self.width {
            return None;
        }
        let i = row as usize * self.width as usize + col as usize;
        self.cells.get_mut(i)
    }

    /// UTF-8 ANSI. Each color run is 24-bit SGR for the cell's 32-bit color.
    pub fn to_ansi(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"\x1b[0m");
        let mut fg = u32::MAX;
        let mut bg = u32::MAX;
        for row in 0..self.height {
            for col in 0..self.width {
                let cell = self.cells[row as usize * self.width as usize + col as usize];
                if cell.fg != fg || cell.bg != bg {
                    let seq = format!(
                        "\x1b[38;2;{};{};{}m\x1b[48;2;{};{};{}m",
                        cell.fg & 0xFF,
                        (cell.fg >> 8) & 0xFF,
                        (cell.fg >> 16) & 0xFF,
                        cell.bg & 0xFF,
                        (cell.bg >> 8) & 0xFF,
                        (cell.bg >> 16) & 0xFF
                    );
                    out.extend_from_slice(seq.as_bytes());
                    fg = cell.fg;
                    bg = cell.bg;
                }
                let mut ch = cell.ch;
                if ch == '\r' || ch == '\n' || ch == '\0' {
                    ch = ' ';
                }
                let mut buf = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
            out.extend_from_slice(b"\r\n");
        }
        out
    }
}
