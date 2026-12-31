use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::protocol::render_ansi::large_text_block_width;
use crate::protocol::{is_large_text_modifier, large_text_modifier};

pub(crate) fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

pub(crate) fn truncate_end(text: &str, max_width: usize) -> String {
    if display_width(text) <= max_width {
        return text.to_string();
    }
    if max_width == 0 {
        return String::new();
    }
    if max_width == 1 {
        return "…".to_string();
    }

    let prefix = take_prefix_width(text, max_width.saturating_sub(1));
    format!("{prefix}…")
}

fn take_prefix_width(text: &str, max_width: usize) -> String {
    let mut output = String::new();
    let mut width = 0usize;
    for ch in text.chars() {
        let ch_width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if width + ch_width > max_width {
            break;
        }
        output.push(ch);
        width += ch_width;
    }
    output
}

pub(crate) fn truncate_large_text(text: &str, max_cells: u16) -> String {
    if large_text_block_width(text) <= max_cells {
        return text.to_string();
    }
    if max_cells < 2 {
        return String::new();
    }
    let mut base = text.to_string();
    loop {
        let Some((last, _)) = base.grapheme_indices(true).next_back() else {
            return String::new();
        };
        base.truncate(last);
        let candidate = format!("{base}…");
        if large_text_block_width(&candidate) <= max_cells {
            return candidate;
        }
    }
}

/// Places `text` as a Kitty OSC 66 two-row block at `x, y`, fitting within
/// `max_cells`. Marks the block cells as skipped so the renderer advances past
/// them instead of overwriting the multicell glyphs. Returns the width used.
pub(crate) fn put_large_text(
    buffer: &mut Buffer,
    x: u16,
    y: u16,
    max_cells: u16,
    text: &str,
    style: Style,
) -> u16 {
    if max_cells < 2 || y.saturating_add(1) >= buffer.area.bottom() || x >= buffer.area.right() {
        return 0;
    }
    let text = truncate_large_text(text, max_cells);
    if text.is_empty() {
        return 0;
    }
    let width = large_text_block_width(&text).min(max_cells);
    if width < 2 {
        return 0;
    }
    let right = x.saturating_add(width).min(buffer.area.right());
    if right.saturating_sub(x) < 2 {
        return 0;
    }
    let style = style.add_modifier(large_text_modifier());
    let bottom = y.saturating_add(2).min(buffer.area.bottom());
    {
        let cell = &mut buffer[(x, y)];
        cell.set_symbol(&text);
        cell.modifier = ratatui::style::Modifier::empty();
        cell.set_style(style);
        cell.skip = false;
    }
    for cy in y..bottom {
        for cx in x..right {
            if cx == x && cy == y {
                continue;
            }
            let cell = &mut buffer[(cx, cy)];
            cell.set_symbol(" ");
            cell.modifier = ratatui::style::Modifier::empty();
            cell.set_style(style);
            cell.skip = true;
        }
    }
    right.saturating_sub(x)
}

/// Converts a run of large-text-marked cells rendered in one row into a single
/// OSC 66 block spanning that row and the next. Returns the block width.
pub(crate) fn promote_large_text_row(
    buffer: &mut Buffer,
    x: u16,
    y: u16,
    right: u16,
) -> u16 {
    let right = right.min(buffer.area.right());
    if x >= right || y >= buffer.area.bottom() {
        return 0;
    }
    let mut runs = Vec::<(u16, String, Style)>::new();
    let mut cx = x;
    while cx < right {
        let cell = &buffer[(cx, y)];
        if !cell.skip && is_large_text_modifier(cell.modifier.bits() as u16) {
            let start = cx;
            let style = cell.style();
            let mut text = String::new();
            while cx < right {
                let cell = &buffer[(cx, y)];
                if cell.skip || !is_large_text_modifier(cell.modifier.bits() as u16) {
                    break;
                }
                text.push_str(cell.symbol());
                // Ratatui resets wide-grapheme continuation cells to empty cells, so
                // advance by the symbol width instead of stepping onto them.
                let advance = UnicodeWidthStr::width(cell.symbol()).max(1) as u16;
                cx = cx.saturating_add(advance).min(right);
            }
            runs.push((start, text, style));
        } else {
            cx += 1;
        }
    }
    if runs.is_empty() {
        return 0;
    }
    let mut placed_until = 0u16;
    for (index, (start, text, style)) in runs.iter().enumerate() {
        let next_start = runs.get(index + 1).map_or(right, |(next, _, _)| *next);
        let max_cells = next_start.saturating_sub(*start);
        let placed = put_large_text(buffer, *start, y, max_cells, text, *style);
        if placed > 0 {
            placed_until = placed_until.max(start.saturating_add(placed));
        }
    }
    placed_until.saturating_sub(x)
}

/// Blanks any Kitty OSC 66 large-text block intersecting `area`, including the
/// anchor and continuation cells outside `area`.
pub(crate) fn clear_large_text_intersecting(buffer: &mut Buffer, area: Rect) {
    let bounds = buffer.area;
    let mut y = bounds.y;
    while y < bounds.bottom() {
        let mut x = bounds.x;
        while x < bounds.right() {
            let cell = &buffer[(x, y)];
            if cell.skip || !is_large_text_modifier(cell.modifier.bits() as u16) {
                x = x.saturating_add(1);
                continue;
            }
            let width = large_text_block_width(cell.symbol()).max(1);
            let right = x.saturating_add(width).min(bounds.right());
            let bottom = y.saturating_add(2).min(bounds.bottom());
            let block = Rect::new(x, y, right.saturating_sub(x), bottom.saturating_sub(y));
            if !block.intersection(area).is_empty() {
                for cy in y..bottom {
                    for cx in x..right {
                        let cell = &mut buffer[(cx, cy)];
                        cell.set_symbol(" ");
                        cell.modifier = Modifier::from_bits_retain(
                            cell.modifier.bits() & !large_text_modifier().bits(),
                        );
                        cell.skip = false;
                    }
                }
            }
            x = right;
        }
        y = y.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_end_uses_display_width() {
        let text = truncate_end("提交 herdr 的反馈", 16);

        assert_eq!(text, "提交 herdr 的反…");
        assert!(display_width(&text) <= 16);
    }

    #[test]
    fn put_large_text_never_inherits_cell_modifiers() {
        let mut buffer = Buffer::empty(ratatui::layout::Rect::new(0, 0, 8, 3));
        buffer[(0, 0)].modifier =
            ratatui::style::Modifier::ITALIC | ratatui::style::Modifier::BOLD;
        buffer[(0, 1)].modifier = ratatui::style::Modifier::ITALIC;

        assert!(put_large_text(&mut buffer, 0, 0, 8, "Hi", Style::default()) > 0);

        assert_eq!(buffer[(0, 0)].modifier, large_text_modifier());
        assert_eq!(buffer[(0, 1)].modifier, large_text_modifier());
        assert!(buffer[(0, 1)].skip);
    }

    #[test]
    fn clear_large_text_intersecting_blanks_only_overlapping_blocks() {
        let mut buffer = Buffer::empty(Rect::new(0, 0, 10, 4));
        assert!(put_large_text(&mut buffer, 0, 0, 5, "Hi", Style::default()) > 0);
        assert!(put_large_text(&mut buffer, 6, 0, 4, "Yo", Style::default()) > 0);

        clear_large_text_intersecting(&mut buffer, Rect::new(3, 0, 2, 2));

        for cy in 0..2 {
            for cx in 0..4 {
                assert_eq!(buffer[(cx, cy)].symbol(), " ", "cell ({cx}, {cy})");
                assert!(!buffer[(cx, cy)].skip, "cell ({cx}, {cy})");
                assert!(
                    !is_large_text_modifier(buffer[(cx, cy)].modifier.bits() as u16),
                    "cell ({cx}, {cy})"
                );
            }
        }
        assert_eq!(buffer[(6, 0)].symbol(), "Yo");
        assert!(is_large_text_modifier(buffer[(6, 0)].modifier.bits() as u16));
        assert!(buffer[(7, 0)].skip);
    }
}
