// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

pub const GLYPH_WIDTH: u32 = 5;
pub const GLYPH_HEIGHT: usize = 10;
pub const CELL_WIDTH: u32 = GLYPH_WIDTH + 1;
pub const CELL_HEIGHT: u32 = 12;

pub fn glyph(character: u8) -> [u8; GLYPH_HEIGHT] {
    match character {
        b'i' => [0, 4, 0, 4, 4, 4, 4, 4, 0, 0],
        b'j' => [0, 4, 0, 4, 4, 4, 4, 4, 4, 8],
        b'q' => [0, 0, 0, 14, 17, 17, 17, 15, 1, 1],
        b'g' => [0, 0, 0, 14, 17, 17, 17, 15, 1, 14],
        b'p' => [0, 0, 0, 30, 17, 17, 17, 30, 16, 16],
        b'y' => [0, 0, 0, 17, 17, 17, 10, 4, 4, 8],
        b',' => [0, 0, 0, 0, 0, 0, 6, 6, 4, 8],
        b';' => [0, 0, 0, 6, 6, 0, 6, 6, 4, 8],
        b'{' => [0, 6, 8, 8, 16, 8, 8, 6, 0, 0],
        b'}' => [0, 12, 2, 2, 1, 2, 2, 12, 0, 0],
        _ => {
            let bitmap = base_glyph(character);
            let mut rows = [0; GLYPH_HEIGHT];
            rows[..bitmap.len()].copy_from_slice(&bitmap);
            rows
        }
    }
}

pub fn glyph_pixels(rows: [u8; GLYPH_HEIGHT]) -> impl Iterator<Item = (usize, u32)> {
    (0..GLYPH_HEIGHT).flat_map(move |row| {
        (0..GLYPH_WIDTH).filter_map(move |column| {
            (rows[row] & (1 << (4 - column)) != 0).then_some((row, column))
        })
    })
}

fn base_glyph(character: u8) -> [u8; 7] {
    const UPPER: [[u8; 7]; 26] = [
        [14, 17, 17, 31, 17, 17, 17],
        [30, 17, 17, 30, 17, 17, 30],
        [14, 17, 16, 16, 16, 17, 14],
        [30, 17, 17, 17, 17, 17, 30],
        [31, 16, 16, 30, 16, 16, 31],
        [31, 16, 16, 30, 16, 16, 16],
        [14, 17, 16, 23, 17, 17, 15],
        [17, 17, 17, 31, 17, 17, 17],
        [14, 4, 4, 4, 4, 4, 14],
        [7, 2, 2, 2, 2, 18, 12],
        [17, 18, 20, 24, 20, 18, 17],
        [16, 16, 16, 16, 16, 16, 31],
        [17, 27, 21, 21, 17, 17, 17],
        [17, 25, 21, 19, 17, 17, 17],
        [14, 17, 17, 17, 17, 17, 14],
        [30, 17, 17, 30, 16, 16, 16],
        [14, 17, 17, 17, 21, 18, 13],
        [30, 17, 17, 30, 20, 18, 17],
        [15, 16, 16, 14, 1, 1, 30],
        [31, 4, 4, 4, 4, 4, 4],
        [17, 17, 17, 17, 17, 17, 14],
        [17, 17, 17, 17, 17, 10, 4],
        [17, 17, 17, 21, 21, 21, 10],
        [17, 17, 10, 4, 10, 17, 17],
        [17, 17, 10, 4, 4, 4, 4],
        [31, 1, 2, 4, 8, 16, 31],
    ];
    const DIGITS: [[u8; 7]; 10] = [
        [14, 17, 19, 21, 25, 17, 14],
        [4, 12, 4, 4, 4, 4, 14],
        [14, 17, 1, 2, 4, 8, 31],
        [30, 1, 1, 14, 1, 1, 30],
        [2, 6, 10, 18, 31, 2, 2],
        [31, 16, 16, 30, 1, 1, 30],
        [14, 16, 16, 30, 17, 17, 14],
        [31, 1, 2, 4, 8, 8, 8],
        [14, 17, 17, 14, 17, 17, 14],
        [14, 17, 17, 15, 1, 1, 14],
    ];
    const LOWER: [[u8; 7]; 26] = [
        [0, 0, 14, 1, 15, 17, 15],
        [16, 16, 30, 17, 17, 17, 30],
        [0, 0, 14, 16, 16, 17, 14],
        [1, 1, 15, 17, 17, 17, 15],
        [0, 0, 14, 17, 31, 16, 14],
        [6, 9, 8, 28, 8, 8, 8],
        [0, 0, 15, 17, 17, 15, 1],
        [16, 16, 30, 17, 17, 17, 17],
        [4, 0, 12, 4, 4, 4, 14],
        [2, 0, 6, 2, 2, 18, 12],
        [16, 16, 18, 20, 24, 20, 18],
        [12, 4, 4, 4, 4, 4, 14],
        [0, 0, 26, 21, 21, 21, 21],
        [0, 0, 30, 17, 17, 17, 17],
        [0, 0, 14, 17, 17, 17, 14],
        [0, 0, 30, 17, 17, 30, 16],
        [0, 0, 15, 17, 17, 15, 1],
        [0, 0, 22, 25, 16, 16, 16],
        [0, 0, 15, 16, 14, 1, 30],
        [8, 8, 28, 8, 8, 9, 6],
        [0, 0, 17, 17, 17, 19, 13],
        [0, 0, 17, 17, 17, 10, 4],
        [0, 0, 17, 17, 21, 21, 10],
        [0, 0, 17, 10, 4, 10, 17],
        [0, 0, 17, 17, 17, 15, 1],
        [0, 0, 31, 2, 4, 8, 31],
    ];

    match character {
        b'A'..=b'Z' => UPPER[usize::from(character - b'A')],
        b'a'..=b'z' => LOWER[usize::from(character - b'a')],
        b'0'..=b'9' => DIGITS[usize::from(character - b'0')],
        b' ' => [0; 7],
        b'!' => [4, 4, 4, 4, 4, 0, 4],
        b'"' => [10, 10, 10, 0, 0, 0, 0],
        b'#' => [10, 31, 10, 10, 31, 10, 0],
        b'$' => [4, 15, 20, 14, 5, 30, 4],
        b'%' => [17, 2, 4, 8, 16, 17, 0],
        b'&' => [12, 18, 20, 8, 21, 18, 13],
        b'\'' => [4, 4, 2, 0, 0, 0, 0],
        b'(' => [2, 4, 8, 8, 8, 4, 2],
        b')' => [8, 4, 2, 2, 2, 4, 8],
        b'*' => [0, 21, 14, 31, 14, 21, 0],
        b'+' => [0, 4, 4, 31, 4, 4, 0],
        b',' => [0, 0, 0, 0, 4, 4, 8],
        b'-' => [0, 0, 0, 31, 0, 0, 0],
        b'.' => [0, 0, 0, 0, 0, 12, 12],
        b'/' => [1, 2, 4, 8, 16, 0, 0],
        b':' => [0, 12, 12, 0, 12, 12, 0],
        b';' => [0, 12, 12, 0, 4, 4, 8],
        b'<' => [2, 4, 8, 16, 8, 4, 2],
        b'=' => [0, 31, 0, 31, 0, 0, 0],
        b'>' => [8, 4, 2, 1, 2, 4, 8],
        b'?' => [14, 17, 1, 2, 4, 0, 4],
        b'@' => [14, 17, 1, 13, 21, 21, 14],
        b'[' => [14, 8, 8, 8, 8, 8, 14],
        b'\\' => [16, 8, 4, 2, 1, 0, 0],
        b']' => [14, 2, 2, 2, 2, 2, 14],
        b'^' => [4, 10, 17, 0, 0, 0, 0],
        b'_' => [0, 0, 0, 0, 0, 0, 31],
        b'`' => [8, 4, 2, 0, 0, 0, 0],
        b'{' => [2, 4, 4, 8, 4, 4, 2],
        b'|' => [4, 4, 4, 4, 4, 4, 4],
        b'}' => [8, 4, 4, 2, 4, 4, 8],
        b'~' => [0, 0, 9, 22, 0, 0, 0],
        _ => [14, 17, 1, 2, 4, 0, 4],
    }
}

#[cfg(test)]
mod tests {
    use super::{glyph, glyph_pixels, CELL_HEIGHT, GLYPH_WIDTH};
    use std::vec;

    const BACKGROUND: u8 = 0;
    const FOREGROUND: u8 = 1;

    #[test]
    fn descender_rows_are_reserved_for_exactly_the_seven_supported_glyphs() {
        let descenders = *b"gjpqy,;";
        for character in 0x20..=0x7e {
            let rows = glyph(character);
            let has_descender = descenders.contains(&character);
            assert_eq!(
                rows[8] != 0 || rows[9] != 0,
                has_descender,
                "unexpected descender rows for {character:#04x}"
            );
            if !has_descender {
                assert_eq!(&rows[8..], &[0, 0], "{character:#04x}");
            }
        }
    }

    #[test]
    fn corrected_ascii_glyphs_match_their_ten_row_shapes() {
        let expected = [
            (b'i', [0, 4, 0, 4, 4, 4, 4, 4, 0, 0]),
            (b'j', [0, 4, 0, 4, 4, 4, 4, 4, 4, 8]),
            (b'q', [0, 0, 0, 14, 17, 17, 17, 15, 1, 1]),
            (b'g', [0, 0, 0, 14, 17, 17, 17, 15, 1, 14]),
            (b'p', [0, 0, 0, 30, 17, 17, 17, 30, 16, 16]),
            (b'y', [0, 0, 0, 17, 17, 17, 10, 4, 4, 8]),
            (b',', [0, 0, 0, 0, 0, 0, 6, 6, 4, 8]),
            (b';', [0, 0, 0, 6, 6, 0, 6, 6, 4, 8]),
            (b'{', [0, 6, 8, 8, 16, 8, 8, 6, 0, 0]),
            (b'}', [0, 12, 2, 2, 1, 2, 2, 12, 0, 0]),
        ];
        for (character, expected_glyph) in expected {
            assert_eq!(glyph(character), expected_glyph, "{character}");
        }
    }

    #[test]
    fn descenders_are_not_overwritten_when_the_next_cell_is_rendered() {
        let descenders = *b"gjpqy,;";
        let scale = 2usize;
        let width = GLYPH_WIDTH as usize * scale;
        let cell_height = CELL_HEIGHT as usize * scale;

        for character in descenders {
            let current = glyph(character);
            let mut shadow = vec![BACKGROUND; width * cell_height * 2];
            draw_glyph(&mut shadow, width, scale, scale, current);
            for row in 8..=9 {
                for column in 0..GLYPH_WIDTH as usize {
                    let bit_is_set = current[row] & (1 << (4 - column)) != 0;
                    for dy in 0..scale {
                        let offset = (scale + row * scale + dy) * width + column * scale;
                        assert_eq!(
                            shadow[offset],
                            if bit_is_set { FOREGROUND } else { BACKGROUND },
                            "character {character}, row {row}, column {column}"
                        );
                    }
                }
            }

            shadow[cell_height * width..(cell_height * 2 * width)].fill(BACKGROUND);
            draw_glyph(&mut shadow, width, cell_height, scale, glyph(b'A'));
            for row in 8..=9 {
                for column in 0..GLYPH_WIDTH as usize {
                    if current[row] & (1 << (4 - column)) != 0 {
                        for dy in 0..scale {
                            let offset = (scale + row * scale + dy) * width + column * scale;
                            assert!(
                                shadow[offset..offset + scale]
                                    .iter()
                                    .all(|pixel| *pixel == FOREGROUND),
                                "character {character} row {row} was overwritten"
                            );
                        }
                    }
                }
            }
        }
    }

    fn draw_glyph(shadow: &mut [u8], width: usize, origin_y: usize, scale: usize, rows: [u8; 10]) {
        for (row, column) in glyph_pixels(rows) {
            for dy in 0..scale {
                let row_start = (origin_y + row * scale + dy) * width;
                for dx in 0..scale {
                    shadow[row_start + column as usize * scale + dx] = FOREGROUND;
                }
            }
        }
    }
}
