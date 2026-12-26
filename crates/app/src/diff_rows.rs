//! Diff rows (unified and side-by-side) shared by the commit details and Changes.

use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, AnyElement, Background, Div, Hsla, InteractiveElement, IntoElement, ParentElement,
    Pixels, SharedString, Styled, StyledText, TextRun,
};
use ui::metrics::{FONT_MONO, FS_SM};
use ui::theme::ThemeColors;

use crate::diff_model::{DiffRow, RowKind, SplitCell, SplitCellKind, SplitRow};
use crate::syntax::{self, HighlightSpan, Highlighted, Token};

/// One diff row and its cells, in pixels.
pub(crate) const DIFF_ROW: f32 = 22.;
pub(crate) const DIFF_GUTTER: f32 = 44.;
const DIFF_MARKER: f32 = 16.;

/// A muted, centred message for a diff that has nothing to paint.
pub(crate) fn diff_note(text: SharedString, colors: ThemeColors) -> Div {
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .items_center()
        .justify_center()
        .text_size(FS_SM)
        .text_color(colors.muted)
        .child(text)
}

/// The width of one diff row: its gutters plus the widest line, or the pane
/// width when the lines are shorter, so a line's background fills the pane.
pub(crate) fn diff_width(cell: Pixels, columns: usize, pane: f32) -> Pixels {
    let text = columns as f32 * f32::from(cell) + 24.;
    px((DIFF_GUTTER * 2. + DIFF_MARKER + text).max(pane))
}

/// One unified-view row: a hunk header, a numbered line or a no-newline note.
pub(crate) fn diff_row(
    row: &DiffRow,
    index: usize,
    width: Pixels,
    colors: ThemeColors,
    old_spans: &[HighlightSpan],
    new_spans: &[HighlightSpan],
    show_numbers: bool,
) -> AnyElement {
    let base = div()
        .id(SharedString::from(format!("diff-row-{index}")))
        .debug_selector(move || format!("diff-row-{index}"))
        .h(px(DIFF_ROW))
        .w(width)
        .flex_none()
        .flex()
        .items_center()
        .whitespace_nowrap();
    match row.kind {
        RowKind::Hunk => base
            .px(px(8.))
            .bg(colors.diff_hunk_bg)
            .text_size(FS_SM)
            .text_color(colors.muted)
            .child(row.text.clone())
            .into_any_element(),
        RowKind::Note => base
            .px(px(8.))
            .text_size(FS_SM)
            .text_color(colors.muted)
            .child(row.text.clone())
            .into_any_element(),
        RowKind::Context | RowKind::Added | RowKind::Removed => {
            let (old_background, new_background, line_background, strong) = match row.kind {
                RowKind::Added => (
                    None,
                    Some(colors.diff_add_bg),
                    Some(colors.diff_add_bg),
                    colors.diff_add_strong,
                ),
                RowKind::Removed => (
                    Some(colors.diff_del_bg),
                    None,
                    Some(colors.diff_del_bg),
                    colors.diff_del_strong,
                ),
                _ => (None, None, None, colors.diff_add_strong),
            };
            let spans = match row.kind {
                RowKind::Removed => old_spans,
                RowKind::Added => new_spans,
                _ => old_spans,
            };
            let mut base = base;
            if show_numbers {
                base = base
                    .child(diff_gutter(row.old_line, old_background, colors))
                    .child(diff_gutter(row.new_line, new_background, colors));
            }
            base.child(diff_marker(row.kind, line_background, colors))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .items_center()
                        .pl(px(6.))
                        .pr(px(6.))
                        .when_some(line_background, |this, background| this.bg(background))
                        .text_color(colors.text)
                        .child(styled_diff_text(
                            &row.text,
                            &row.emphasis,
                            spans,
                            colors,
                            strong,
                        )),
                )
                .into_any_element()
        }
    }
}

/// One 44 px line-number gutter; an empty cell when the line is not on that
/// side of the diff.
pub(crate) fn diff_gutter(line: Option<u32>, background: Option<Hsla>, colors: ThemeColors) -> Div {
    div()
        .w(px(DIFF_GUTTER))
        .flex_none()
        .h_full()
        .flex()
        .items_center()
        .justify_end()
        .pr(px(6.))
        .when_some(background, |this, background| this.bg(background))
        .text_color(colors.muted)
        .child(line.map(|line| line.to_string()).unwrap_or_default())
}

/// The 16 px `+` / `−` marker column.
pub(crate) fn diff_marker(kind: RowKind, background: Option<Hsla>, colors: ThemeColors) -> Div {
    let (marker, color) = match kind {
        RowKind::Added => ('+', colors.success),
        RowKind::Removed => ('−', colors.error),
        _ => (' ', colors.muted),
    };
    div()
        .w(px(DIFF_MARKER))
        .flex_none()
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .when_some(background, |this, background| this.bg(background))
        .text_color(color)
        .child(marker.to_string())
}

/// The width of one side-by-side row: two gutters and two equal text halves.
pub(crate) fn split_width(pane: f32) -> Pixels {
    // Two equal halves that fill the pane whatever the content width; each
    // half clips its own lines (design: `.sbs { overflow: hidden }`).
    px(pane)
}

/// How a pane draws its side-by-side rows.
pub(crate) struct SplitStyle<'a> {
    pub(crate) width: Pixels,
    /// The width of each text half.
    pub(crate) half: Pixels,
    pub(crate) colors: ThemeColors,
    pub(crate) show_numbers: bool,
    /// The start of a row's element id, before its index.
    pub(crate) id_prefix: &'static str,
    /// Whether the id is also the row's debug selector.
    pub(crate) debug_selector: bool,
    /// The fill of a half that has no line.
    pub(crate) missing: Background,
    pub(crate) highlight: &'a Highlighted,
}

/// One side-by-side row: a hunk header, a note, or an old/new cell pair.
pub(crate) fn split_row(row: &SplitRow, index: usize, style: &SplitStyle) -> AnyElement {
    let SplitStyle {
        colors,
        highlight,
        id_prefix,
        ..
    } = *style;
    let base = div()
        .id(SharedString::from(format!("{id_prefix}-{index}")))
        .when(style.debug_selector, |this| {
            this.debug_selector(move || format!("{id_prefix}-{index}"))
        })
        .h(px(DIFF_ROW))
        .w(style.width)
        .flex_none()
        .flex()
        .items_center()
        .whitespace_nowrap();
    match row {
        SplitRow::Header(text) => base
            .px(px(8.))
            .bg(colors.diff_hunk_bg)
            .text_size(FS_SM)
            .text_color(colors.muted)
            .child(text.clone())
            .into_any_element(),
        SplitRow::Note(text) => base
            .px(px(8.))
            .text_size(FS_SM)
            .text_color(colors.muted)
            .child(text.clone())
            .into_any_element(),
        SplitRow::Pair { old, new } => {
            let mut base = base;
            if style.show_numbers {
                base = base.child(split_gutter(old.as_ref(), colors));
            }
            base = base.child(split_content(
                old.as_ref(),
                style,
                highlight.spans(true, old.as_ref().map(|cell| cell.line)),
            ));
            if style.show_numbers {
                base = base.child(
                    split_gutter(new.as_ref(), colors)
                        .border_l_1()
                        .border_color(colors.border),
                );
            }
            base.child(split_content(
                new.as_ref(),
                style,
                highlight.spans(false, new.as_ref().map(|cell| cell.line)),
            ))
            .into_any_element()
        }
    }
}

/// A split row's line-number gutter; a missing side stays transparent.
fn split_gutter(cell: Option<&SplitCell>, colors: ThemeColors) -> Div {
    let background = cell.and_then(|cell| match cell.kind {
        SplitCellKind::Added => Some(colors.diff_add_bg),
        SplitCellKind::Removed => Some(colors.diff_del_bg),
        SplitCellKind::Context => None,
    });
    div()
        .w(px(DIFF_GUTTER))
        .flex_none()
        .h_full()
        .flex()
        .items_center()
        .justify_end()
        .pr(px(6.))
        .when_some(background, |this, background| this.bg(background))
        .text_color(colors.muted)
        .child(cell.map(|cell| cell.line.to_string()).unwrap_or_default())
}

/// One half of a split row. A missing side is a filler without text.
fn split_content(cell: Option<&SplitCell>, style: &SplitStyle, spans: &[HighlightSpan]) -> Div {
    let colors = style.colors;
    let content = div()
        .w(style.half)
        .flex_none()
        .h_full()
        .flex()
        .items_center()
        .pl(px(6.))
        .pr(px(6.))
        .overflow_hidden();
    let Some(cell) = cell else {
        return content.bg(style.missing);
    };
    let (background, strong) = match cell.kind {
        SplitCellKind::Added => (Some(colors.diff_add_bg), colors.diff_add_strong),
        SplitCellKind::Removed => (Some(colors.diff_del_bg), colors.diff_del_strong),
        SplitCellKind::Context => (None, colors.diff_add_strong),
    };
    content
        .when_some(background, |this, background| this.bg(background))
        .text_color(colors.text)
        .child(styled_diff_text(
            &cell.text,
            &cell.emphasis,
            spans,
            colors,
            strong,
        ))
}

/// A line's text with the word-diff ranges painted over the line background.
///
/// GPUI text runs carry the background but no corner radius, so the design's
/// 2 px radius is dropped, like the history search's highlight.
pub(crate) fn styled_diff_text(
    text: &str,
    emphasis: &[std::ops::Range<usize>],
    spans: &[HighlightSpan],
    colors: ThemeColors,
    background: Hsla,
) -> StyledText {
    if emphasis.is_empty() && spans.is_empty() {
        return StyledText::new(SharedString::from(text.to_owned()));
    }
    let runs = diff_text_runs(text, emphasis, spans, colors, background);
    if runs.is_empty() {
        return StyledText::new(SharedString::from(text.to_owned()));
    }
    StyledText::new(SharedString::from(text.to_owned())).with_runs(runs)
}

/// The runs of [`styled_diff_text`], one per stretch of the same style.
fn diff_text_runs(
    text: &str,
    emphasis: &[std::ops::Range<usize>],
    spans: &[HighlightSpan],
    colors: ThemeColors,
    background: Hsla,
) -> Vec<TextRun> {
    let font = gpui::font(FONT_MONO);
    syntax::line_segments(text, spans, emphasis)
        .into_iter()
        .map(|segment| {
            let color = segment
                .token
                .map(|token| token_color(token, colors))
                .unwrap_or(colors.text);
            diff_text_run(
                segment.range.len(),
                &font,
                color,
                segment.changed.then_some(background),
            )
        })
        .collect()
}

/// The theme colour of a syntax token.
fn token_color(token: Token, colors: ThemeColors) -> Hsla {
    match token {
        Token::Keyword => colors.code_kw,
        Token::String => colors.code_str,
        Token::Number => colors.code_num,
        Token::Comment => colors.code_com,
        Token::Type => colors.code_ty,
        Token::Function => colors.code_fn,
    }
}

fn diff_text_run(len: usize, font: &gpui::Font, color: Hsla, background: Option<Hsla>) -> TextRun {
    TextRun {
        len,
        font: font.clone(),
        color,
        background_color: background,
        underline: None,
        strikethrough: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cyrillic and emoji: 4 + 6 + 6 + 11 + 4 bytes.
    const TEXT: &str = "Ёж 🦀 шёл в лес 🌲";

    /// Without syntax spans the runs are the changed words on the strong
    /// background and plain text between them, all in the text colour.
    #[test]
    fn emphasis_without_spans_gives_byte_exact_runs() {
        let colors = ui::Theme::dark().colors;
        let strong = colors.diff_add_strong;
        let (start, middle, end) = (0..4, 10..16, 27..31);
        let cases = [
            (vec![start.clone()], vec![(4, true), (27, false)]),
            (
                vec![middle.clone()],
                vec![(10, false), (6, true), (15, false)],
            ),
            (vec![end.clone()], vec![(27, false), (4, true)]),
            (
                vec![start, middle, end],
                vec![(4, true), (6, false), (6, true), (11, false), (4, true)],
            ),
        ];

        for (emphasis, expected) in cases {
            let runs = diff_text_runs(TEXT, &emphasis, &[], colors, strong);
            let actual: Vec<_> = runs
                .iter()
                .map(|run| (run.len, run.background_color, run.color))
                .collect();
            let expected: Vec<_> = expected
                .into_iter()
                .map(|(len, changed)| (len, changed.then_some(strong), colors.text))
                .collect();
            assert_eq!(actual, expected, "emphasis {emphasis:?}");
            assert_eq!(runs.iter().map(|run| run.len).sum::<usize>(), TEXT.len());
        }
    }
}
