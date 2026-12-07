use gpui::prelude::FluentBuilder as _;
use gpui::{
    FontStyle, FontWeight, HighlightStyle, IntoElement, ParentElement as _, SharedString,
    Styled as _, StyledText, div, px, rgb,
};
use gpui_component::button::Button;
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::ops::Range;

use super::Palette;

#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Strong,
    Emphasis,
    Strike,
    Code,
    Link,
}

#[derive(Clone, Copy)]
pub(super) struct TaskMarker {
    pub byte: usize,
    pub checked: bool,
}

impl TaskMarker {
    pub(super) fn replacement(self, source: &str) -> Option<(Range<usize>, &'static str)> {
        let new = match (self.checked, source.as_bytes().get(self.byte)?) {
            (true, b'x' | b'X') => " ",
            (false, b' ') => "x",
            _ => return None,
        };
        // GPUI input ranges are UTF-16; pulldown-cmark reports byte offsets.
        let pos = source.get(..self.byte)?.encode_utf16().count();
        Some((pos..pos + 1, new))
    }
}

#[derive(Default)]
struct Line {
    task: Option<TaskMarker>,
    text: String,
    spans: Vec<(Range<usize>, Mark)>,
}

impl Line {
    fn push(&mut self, s: &str, marks: &[Mark]) {
        let start = self.text.len();
        self.text.push_str(s);
        self.spans
            .extend(marks.iter().map(|&mark| (start..self.text.len(), mark)));
    }

    fn render(&self, palette: Palette) -> StyledText {
        // Marks over the same range compose (e.g. bold inside a link).
        let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
        for (range, mark) in &self.spans {
            if range.is_empty() {
                continue;
            }
            if highlights.last().is_none_or(|(r, _)| r != range) {
                highlights.push((range.clone(), HighlightStyle::default()));
            }
            let (_, style) = highlights.last_mut().unwrap();
            match mark {
                Mark::Strong => style.font_weight = Some(FontWeight::BOLD),
                Mark::Emphasis => style.font_style = Some(FontStyle::Italic),
                Mark::Strike => {
                    style.strikethrough = Some(gpui::StrikethroughStyle {
                        thickness: px(1.),
                        ..Default::default()
                    })
                }
                Mark::Code => style.background_color = Some(rgb(palette.panel).into()),
                Mark::Link => style.color = Some(rgb(palette.accent).into()),
            }
        }
        StyledText::new(SharedString::from(self.text.clone())).with_highlights(highlights)
    }
}

pub struct Preview(Vec<Block>);

enum Block {
    Text {
        line: Line,
        heading: u8,
        depth: usize,
        quote: usize,
    },
    Code {
        text: Line,
        language: String,
    },
    Table {
        alignment: Vec<Alignment>,
        header: Vec<Line>,
        rows: Vec<Vec<Line>>,
    },
    Rule,
}

#[derive(Default)]
struct Parse {
    blocks: Vec<Block>,
    line: Line,
    heading: u8,
    marks: Vec<Mark>,
    lists: Vec<Option<u64>>,
    quote: usize,
    image: bool,
    code: Option<String>,
    alignment: Option<Vec<Alignment>>,
    table_head: Vec<Line>,
    table_row: Vec<Line>,
    table_rows: Vec<Vec<Line>>,
}

impl Parse {
    fn flush(&mut self) {
        if self.line.task.is_some() || !self.line.text.is_empty() {
            self.blocks.push(Block::Text {
                line: std::mem::take(&mut self.line),
                heading: self.heading,
                depth: self.lists.len(),
                quote: self.quote,
            });
        }
    }

    fn finish_mark(&mut self, mark: Mark) {
        if let Some(index) = self.marks.iter().rposition(|m| *m == mark) {
            self.marks.remove(index);
        }
    }
}

pub fn parse(source: &str) -> Preview {
    let mut out = Parse::default();
    let opts = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_TABLES;
    for (event, span) in Parser::new_ext(source, opts).into_offset_iter() {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                out.flush();
                out.heading = match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    _ => 3,
                };
            }
            Event::End(TagEnd::Heading(_)) => {
                out.flush();
                out.heading = 0;
            }
            Event::End(TagEnd::Paragraph | TagEnd::Item) => out.flush(),
            Event::Start(Tag::BlockQuote(_)) => {
                out.flush();
                out.quote += 1;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                out.flush();
                out.quote -= 1;
            }
            Event::Start(Tag::List(start)) => {
                out.flush();
                out.lists.push(start);
            }
            Event::End(TagEnd::List(_)) => {
                out.flush();
                out.lists.pop();
            }
            Event::Start(Tag::Item) => {
                out.flush();
                if let Some(Some(number)) = out.lists.last_mut() {
                    out.line.push(&format!("{number}.  "), &[]);
                    *number = number.saturating_add(1);
                } else {
                    out.line.push("•  ", &[]);
                }
            }
            Event::TaskListMarker(checked) => {
                out.line = Line::default();
                // Use the parser's source span, not a search for identical list text.
                let raw = &source.as_bytes()[span.clone()];
                if raw.ends_with(b"[ ]") || raw.ends_with(b"[x]") || raw.ends_with(b"[X]") {
                    out.line.task = Some(TaskMarker {
                        byte: span.end - 2,
                        checked,
                    });
                } else {
                    out.line.push(if checked { "☑  " } else { "☐  " }, &[]);
                }
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                out.flush();
                out.code = Some(match kind {
                    CodeBlockKind::Indented => String::new(),
                    CodeBlockKind::Fenced(info) => info.into_string(),
                });
            }
            Event::End(TagEnd::CodeBlock) => out.blocks.push(Block::Code {
                text: std::mem::take(&mut out.line),
                language: out.code.take().unwrap_or_default(),
            }),
            Event::Start(Tag::Table(alignment)) => {
                out.flush();
                out.alignment = Some(alignment);
            }
            Event::End(TagEnd::TableCell) => out.table_row.push(std::mem::take(&mut out.line)),
            Event::End(TagEnd::TableHead) => out.table_head = std::mem::take(&mut out.table_row),
            Event::End(TagEnd::TableRow) => out.table_rows.push(std::mem::take(&mut out.table_row)),
            Event::End(TagEnd::Table) => out.blocks.push(Block::Table {
                alignment: out.alignment.take().unwrap_or_default(),
                header: std::mem::take(&mut out.table_head),
                rows: std::mem::take(&mut out.table_rows),
            }),
            Event::Start(Tag::Strong) => out.marks.push(Mark::Strong),
            Event::End(TagEnd::Strong) => out.finish_mark(Mark::Strong),
            Event::Start(Tag::Emphasis) => out.marks.push(Mark::Emphasis),
            Event::End(TagEnd::Emphasis) => out.finish_mark(Mark::Emphasis),
            Event::Start(Tag::Strikethrough) => out.marks.push(Mark::Strike),
            Event::End(TagEnd::Strikethrough) => out.finish_mark(Mark::Strike),
            Event::Start(Tag::Link { .. }) => out.marks.push(Mark::Link),
            Event::End(TagEnd::Link) => out.finish_mark(Mark::Link),
            Event::Start(Tag::Image { .. }) => {
                if !out.image {
                    out.line.push("[Image blocked: ", &[]);
                    out.image = true;
                }
            }
            Event::End(TagEnd::Image) => {
                if out.image {
                    out.line.push("]", &[]);
                    out.image = false;
                }
            }
            Event::Text(s) => out.line.push(&s, &out.marks),
            Event::Code(s) => {
                let mut marks = out.marks.clone();
                marks.push(Mark::Code);
                out.line.push(&s, &marks);
            }
            Event::SoftBreak | Event::HardBreak => out.line.push("\n", &[]),
            Event::Rule => {
                out.flush();
                out.blocks.push(Block::Rule);
            }
            // Raw HTML is discarded. Destinations never enter an I/O, SVG, or URL-open API.
            _ => (),
        }
    }
    out.flush();
    Preview(out.blocks)
}

impl Preview {
    pub(super) fn render(
        &self,
        colors: Palette,
        control: impl Fn(TaskMarker) -> Option<Button>,
    ) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .font_family("Roboto")
            .children(self.0.iter().map(|block| {
                match block {
                    Block::Text {
                        line,
                        heading,
                        depth,
                        quote,
                    } => {
                        let size = match heading {
                            1 => 26.,
                            2 => 21.,
                            3 => 17.,
                            _ => 16.,
                        };
                        let mut el = div()
                            .pl(px((*depth * 16 + *quote * 14) as f32))
                            .text_size(px(size))
                            .line_height(px(size * if *heading == 0 { 1.65 } else { 1.3 }))
                            .when_some(line.task, |el, task| {
                                let el = el.flex().items_start().gap_1();
                                if let Some(button) = control(task) {
                                    el.child(button)
                                } else {
                                    el.child(if task.checked { "☑" } else { "☐" })
                                }
                            })
                            .child(line.render(colors));
                        if *heading > 0 {
                            el = el.font_weight(FontWeight::SEMIBOLD).pt_2().pb_1();
                        }
                        if *quote > 0 {
                            el = el
                                .border_l_2()
                                .border_color(rgb(colors.accent))
                                .text_color(rgb(colors.muted));
                        }
                        el.into_any_element()
                    }
                    Block::Code { text, language } => div()
                        .bg(rgb(colors.panel))
                        .p_3()
                        .text_size(px(14.))
                        .child(
                            div()
                                .text_color(rgb(colors.muted))
                                .text_size(px(12.))
                                .child(language.clone()),
                        )
                        .child(div().font_family("monospace").child(text.render(colors)))
                        .into_any_element(),
                    Block::Table {
                        alignment,
                        header,
                        rows,
                    } => div()
                        .flex()
                        .flex_col()
                        .text_size(px(14.))
                        .child(
                            table_row(header, alignment, colors).font_weight(FontWeight::SEMIBOLD),
                        )
                        .children(rows.iter().map(|row| table_row(row, alignment, colors)))
                        .into_any_element(),
                    Block::Rule => div()
                        .my_2()
                        .h(px(1.))
                        .bg(rgb(colors.rule))
                        .into_any_element(),
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn task_controls_target_only_parsed_markers_after_unicode() {
        let text =
            "🛶 [x] `- [ ] inline`\n\n- [X] repeat  \n- [ ] repeat\n\n```\n- [ ] code\n```\n";
        let markers: Vec<_> = parse(text)
            .0
            .into_iter()
            .filter_map(|b| match b {
                Block::Text { line, .. } => line.task,
                _ => None,
            })
            .collect();
        assert_eq!(markers.len(), 2);
        for (m, raw, replacement) in [
            (markers[0], "[X] repeat", " "),
            (markers[1], "[ ] repeat", "x"),
        ] {
            let offset = text.find(raw).unwrap() + 1;
            assert_eq!(m.byte, offset);
            let units = text[..offset].encode_utf16().count();
            assert_eq!(m.replacement(text), Some((units..units + 1, replacement)));
        }
    }
}

fn table_row(row: &[Line], alignment: &[Alignment], colors: Palette) -> gpui::Div {
    div()
        .flex()
        .border_b_1()
        .border_color(rgb(colors.rule))
        .children(row.iter().zip(alignment).map(|(cell, align)| {
            let el = div().flex_1().min_w_0().p_2().child(cell.render(colors));
            match align {
                Alignment::Right => el.text_right(),
                Alignment::Center => el.text_center(),
                _ => el,
            }
        }))
}
