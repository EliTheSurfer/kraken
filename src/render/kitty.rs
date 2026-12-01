use std::fmt::Write as _;
use std::num::NonZeroU16;

use image::RgbaImage;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::layout::Rect;
use ratatui::style::Color;

use super::diacritics::DIACRITICS;

const PLACEHOLDER: char = '\u{10EEEE}';
const CHUNK_CHARS: usize = 4096;
const UNIT_WIDTH: CellDiffOption = CellDiffOption::ForcedWidth(NonZeroU16::new(1).unwrap());
const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
pub const MAX_CELLS: u16 = DIACRITICS.len() as u16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ImageId(u32);

impl ImageId {
    pub fn new(value: u32) -> ImageId {
        ImageId((value & 0x00ff_ffff).max(1))
    }

    pub fn value(self) -> u32 {
        self.0
    }

    fn color(self) -> Color {
        let [_, red, green, blue] = self.0.to_be_bytes();
        Color::Rgb(red, green, blue)
    }
}

pub struct IdAllocator {
    next: u32,
}

impl IdAllocator {
    pub fn starting_at(seed: u32) -> IdAllocator {
        IdAllocator {
            next: (seed & 0x00ff_ffff).max(1),
        }
    }

    pub fn next_id(&mut self) -> ImageId {
        let id = ImageId::new(self.next);
        self.next = (self.next % 0x00ff_ffff) + 1;
        id
    }
}

pub fn encode_png(image: &RgbaImage) -> Vec<u8> {
    let mut bytes = Vec::new();
    let encoder = PngEncoder::new_with_quality(&mut bytes, CompressionType::Fast, FilterType::Sub);
    let encoded = image::ImageEncoder::write_image(
        encoder,
        image.as_raw(),
        image.width(),
        image.height(),
        image::ExtendedColorType::Rgba8,
    );
    match encoded {
        Ok(()) => bytes,
        Err(_) => Vec::new(),
    }
}

pub fn transmit(id: ImageId, png: &[u8], cols: u16, rows: u16) -> String {
    let encoded = base64(png);
    let chunks: Vec<&str> = encoded
        .as_bytes()
        .chunks(CHUNK_CHARS)
        .map(|chunk| std::str::from_utf8(chunk).unwrap_or_default())
        .collect();
    let last = chunks.len().saturating_sub(1);
    let mut sequence = String::with_capacity(encoded.len() + chunks.len() * 16 + 64);
    for (position, chunk) in chunks.iter().enumerate() {
        let more = u8::from(position < last);
        if position == 0 {
            let _ = write!(
                sequence,
                "\x1b_Gq=2,i={},a=T,U=1,f=100,t=d,c={cols},r={rows},m={more};{chunk}\x1b\\",
                id.value()
            );
            continue;
        }
        let _ = write!(sequence, "\x1b_Gm={more};{chunk}\x1b\\");
    }
    sequence
}

pub fn delete(id: ImageId) -> String {
    format!("\x1b_Gq=2,a=d,d=I,i={}\x1b\\", id.value())
}

pub fn base64(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let first = group[0];
        let second = group.get(1).copied().unwrap_or(0);
        let third = group.get(2).copied().unwrap_or(0);
        let joined = (u32::from(first) << 16) | (u32::from(second) << 8) | u32::from(third);
        let symbol = |shift: u32| BASE64[((joined >> shift) & 0x3f) as usize] as char;
        text.push(symbol(18));
        text.push(symbol(12));
        text.push(if group.len() > 1 { symbol(6) } else { '=' });
        text.push(if group.len() > 2 { symbol(0) } else { '=' });
    }
    text
}

pub fn placeholder_symbol(image_row: u16, image_col: u16) -> String {
    let mut symbol = String::with_capacity(12);
    symbol.push(PLACEHOLDER);
    symbol.push(DIACRITICS[usize::from(image_row.min(MAX_CELLS - 1))]);
    symbol.push(DIACRITICS[usize::from(image_col.min(MAX_CELLS - 1))]);
    symbol
}

pub fn place_row(buffer: &mut Buffer, area: Rect, y: u16, id: ImageId, image_row: u16, cols: u16) {
    if y < area.top() || y >= area.bottom() || image_row >= MAX_CELLS {
        return;
    }
    let width = cols.min(area.width).min(MAX_CELLS);
    for column in 0..width {
        let Some(cell) = buffer.cell_mut((area.x + column, y)) else {
            continue;
        };
        cell.set_symbol(&placeholder_symbol(image_row, column))
            .set_fg(id.color())
            .set_diff_option(UNIT_WIDTH);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard_alphabet_with_padding() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn ids_stay_in_24_bits_and_skip_zero() {
        assert_eq!(ImageId::new(0).value(), 1);
        assert_eq!(ImageId::new(0x1234_5678).value(), 0x34_5678);
        let mut ids = IdAllocator::starting_at(0x00ff_ffff);
        assert_eq!(ids.next_id().value(), 0x00ff_ffff);
        assert_eq!(ids.next_id().value(), 1);
    }

    #[test]
    fn transmission_is_chunked_and_names_the_placement_size() {
        let png = vec![7u8; 5000];
        let sequence = transmit(ImageId::new(42), &png, 6, 64);
        assert!(sequence.starts_with("\x1b_Gq=2,i=42,a=T,U=1,f=100,t=d,c=6,r=64,m=1;"));
        assert_eq!(sequence.matches("\x1b_G").count(), 2);
        assert!(sequence.contains("\x1b_Gm=0;"));
        assert!(sequence.ends_with("\x1b\\"));
    }

    #[test]
    fn single_chunk_transmission_ends_at_once() {
        let sequence = transmit(ImageId::new(3), &[1, 2, 3], 1, 1);
        assert_eq!(sequence.matches("\x1b_G").count(), 1);
        assert!(sequence.contains(",m=0;AQID\x1b\\"));
    }

    #[test]
    fn deletion_frees_the_image_data() {
        assert_eq!(delete(ImageId::new(9)), "\x1b_Gq=2,a=d,d=I,i=9\x1b\\");
    }

    #[test]
    fn placeholders_carry_row_and_column_and_the_id_as_color() {
        let area = Rect::new(2, 0, 3, 4);
        let mut buffer = Buffer::empty(Rect::new(0, 0, 10, 4));
        place_row(&mut buffer, area, 1, ImageId::new(0x01_0203), 5, 2);
        let cell = &buffer[(2, 1)];
        assert_eq!(cell.symbol(), placeholder_symbol(5, 0));
        assert_eq!(cell.fg, Color::Rgb(1, 2, 3));
        assert_eq!(buffer[(3, 1)].symbol(), placeholder_symbol(5, 1));
        assert_eq!(buffer[(4, 1)].symbol(), " ");
    }

    #[test]
    fn png_round_trips() {
        let image = RgbaImage::from_pixel(3, 2, image::Rgba([10, 20, 30, 255]));
        let decoded = image::load_from_memory(&encode_png(&image))
            .expect("decode")
            .to_rgba8();
        assert_eq!(decoded, image);
    }
}
