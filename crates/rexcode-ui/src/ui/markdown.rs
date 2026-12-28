//! Block-level Markdown for assistant replies.
//!
//! Replies are untrusted. Everything is shown as plain text: nothing is
//! clickable or fetched, and HTML and inline markers appear as written. The one
//! exception is email addresses, which [`super::private`] hides until asked.
//!
//! A reply streams in, so [`Document`] keeps the blocks which later text cannot
//! change and reparses only the tail. Long code, paragraphs and tables are
//! divided into several blocks to keep that tail short.

use std::collections::BTreeSet;
use std::rc::Rc;

use crownui::ext::{Kind, NodeId};
use crownui::prelude::*;

use super::theme::tone;
use crate::present::Entry;

/// The most lines one code or paragraph block holds.
const BLOCK_LINES: usize = 64;
// Virtualization is per message. Bound the number of mounted descendants.
const MAX_BLOCKS: usize = 256;
/// Wider tables are shown as written.
const MAX_COLUMNS: usize = 16;
/// Deeper list items are indented no further.
const MAX_DEPTH: usize = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Block {
    Table(Vec<Vec<String>>),
    Paragraph {
        text: String,
        continued: bool,
    },
    Heading {
        level: u8,
        text: String,
    },
    Item {
        depth: usize,
        marker: String,
        text: String,
    },
    Code {
        language: String,
        text: String,
        continued: bool,
    },
    /// One table row. Columns share the width equally, so rows line up without
    /// knowing about each other.
    Row {
        header: bool,
        cells: Vec<String>,
    },
    Rule,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fence {
    mark: u8,
    length: usize,
    indent: usize,
}

/// What the parser is inside of between two blocks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Normal,
    Paragraph,
    Fence(Fence),
    Table(usize),
}

#[derive(Debug)]
struct Parsed {
    /// Where parsing of this block began, and in which state.
    start: usize,
    state: State,
    block: Rc<Block>,
}

#[derive(Debug, Default)]
pub(super) struct Document {
    source: String,
    blocks: Vec<Parsed>,
}

/// One text node of a reply: the index of its block, and which of the block's
/// texts it is.
pub(super) type Segment = (usize, usize);

/// Told the node of every text which [`Document::segments`] lists, as it mounts.
pub(super) type TextHook = Rc<dyn Fn(&mut Cx, Segment, NodeId)>;

/// The part of a code block's language label. Its code is part 0.
const LANGUAGE: usize = 1;

impl Document {
    /// The texts as they are shown, in reading order. List markers are left out.
    pub(super) fn segments(&self) -> impl Iterator<Item = (Segment, &str)> {
        self.blocks.iter().enumerate().flat_map(|(index, parsed)| {
            let (label, body, cells): (Option<&str>, Option<&str>, &[String]) = match &*parsed.block
            {
                Block::Code { language, text, .. } => (Some(language), Some(text), &[]),
                Block::Row { cells, .. } => (None, None, cells),
                block => (None, body(block), &[]),
            };
            let label = label.map(|label| ((index, LANGUAGE), label));
            let body = body.map(|body| ((index, 0), body));
            let cells = cells.iter().enumerate();
            let cells = cells.map(move |(column, cell)| ((index, column), cell.as_str()));
            label.into_iter().chain(body).chain(cells)
        })
    }

    /// Returns whether the source changed.
    pub(super) fn update(&mut self, text: &str) -> bool {
        let Some(added) = text.strip_prefix(self.source.as_str()) else {
            self.source.clear();
            self.source.push_str(text);
            self.blocks.clear();
            parse(&self.source, 0, State::Normal, &mut self.blocks);
            return true;
        };
        if added.is_empty() {
            return false;
        }
        // Where a block begins depends on at most its first two lines. Once
        // both are complete, appended text cannot move that boundary.
        let restart = self.blocks.iter().rposition(|parsed| {
            self.source[parsed.start..]
                .match_indices('\n')
                .nth(1)
                .is_some()
        });
        let (start, state) = match restart {
            Some(index) => {
                let Parsed { start, state, .. } = self.blocks[index];
                self.blocks.truncate(index);
                (start, state)
            }
            None => {
                self.blocks.clear();
                (0, State::Normal)
            }
        };
        self.source.push_str(added);
        parse(&self.source, start, state, &mut self.blocks);
        true
    }

    fn rows(&self) -> Vec<(usize, Rc<Block>)> {
        // Keep parser rows separate so a streamed cell only reparses the tail.
        // Group adjacent rows into a shared viewport for layout and panning.
        let mut items: Vec<BlockRow> = Vec::with_capacity(self.blocks.len());
        let mut rows = self.blocks.iter().enumerate().peekable();
        while let Some((index, parsed)) = rows.next() {
            if let Block::Row { cells, .. } = &*parsed.block {
                let mut table = vec![cells.clone()];
                while table.len() < 200
                    && let Some((_, next)) = rows.peek()
                    && let Block::Row {
                        header: false,
                        cells,
                    } = &*next.block
                {
                    table.push(cells.clone());
                    rows.next();
                }
                items.push((index, Rc::new(Block::Table(table))));
            } else {
                items.push((index, Rc::clone(&parsed.block)));
            }
        }
        items
    }
}

/// The line at `position` without its ending, and where the next one starts.
fn line_at(source: &str, position: usize) -> Option<(&str, usize)> {
    let rest = source.get(position..).filter(|rest| !rest.is_empty())?;
    let (line, used) = match rest.find('\n') {
        Some(end) => (&rest[..end], end + 1),
        None => (rest, rest.len()),
    };
    Some((line.strip_suffix('\r').unwrap_or(line), position + used))
}

fn indentation(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// The fence a line opens, and the language named after it.
fn opening(line: &str) -> Option<(Fence, &str)> {
    let indent = indentation(line);
    let rest = &line[indent..];
    let mark = *rest.as_bytes().first()?;
    if indent > 3 || !matches!(mark, b'`' | b'~') {
        return None;
    }
    let length = rest.bytes().take_while(|byte| *byte == mark).count();
    let info = &rest[length..];
    if length < 3 || (mark == b'`' && info.contains('`')) {
        return None;
    }
    let fence = Fence {
        mark,
        length,
        indent,
    };
    Some((fence, info.split_whitespace().next().unwrap_or_default()))
}

fn closes(line: &str, fence: Fence) -> bool {
    let rest = line.trim_start_matches(' ').trim_end();
    indentation(line) <= 3
        && rest.len() >= fence.length
        && rest.bytes().all(|byte| byte == fence.mark)
}

fn heading(line: &str) -> Option<(u8, &str)> {
    let rest = line.trim_start_matches(' ');
    let after = rest.trim_start_matches('#');
    let level = rest.len() - after.len();
    if indentation(line) > 3
        || !(1..=6).contains(&level)
        || !(after.is_empty() || after.starts_with([' ', '\t']))
    {
        return None;
    }
    let mut text = after.trim();
    let open = text.trim_end_matches('#');
    if open.is_empty() || open.ends_with(' ') {
        text = open.trim_end();
    }
    Some((u8::try_from(level).ok()?, text))
}

fn rule(line: &str) -> bool {
    let mut marks = line.bytes().filter(|byte| !matches!(byte, b' ' | b'\t'));
    let Some(first @ (b'-' | b'*' | b'_')) = marks.next() else {
        return false;
    };
    let mut count = 1;
    indentation(line) <= 3
        && marks.all(|mark| {
            count += 1;
            mark == first
        })
        && count >= 3
}

/// A list item as its depth, marker and text.
fn item(line: &str) -> Option<(usize, String, &str)> {
    let rest = line.trim_start_matches([' ', '\t']);
    let depth = ((line.len() - rest.len()) / 2).min(MAX_DEPTH);
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let (marker, text) = if let Some(text) = rest.strip_prefix(['-', '*', '+']) {
        ("•".to_owned(), text)
    } else if (1..=9).contains(&digits) {
        let text = rest[digits..].strip_prefix(['.', ')'])?;
        (rest[..=digits].to_owned(), text)
    } else {
        return None;
    };
    let text = text.strip_prefix([' ', '\t'])?.trim_start();
    if let Some(done) = text.strip_prefix("[ ] ") {
        return Some((depth, "☐".to_owned(), done));
    }
    if let Some(done) = text
        .strip_prefix("[x] ")
        .or_else(|| text.strip_prefix("[X] "))
    {
        return Some((depth, "☑".to_owned(), done));
    }
    Some((depth, marker, text))
}

/// The cells of a line with at least one unescaped `|`.
fn cells(line: &str) -> Option<Vec<String>> {
    if !line.contains('|') {
        return None;
    }
    let line = line.trim();
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut characters = line.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '\\' if characters.peek() == Some(&'|') => cell.extend(characters.next()),
            '|' if cells.len() > MAX_COLUMNS => return None,
            '|' => cells.push(std::mem::take(&mut cell)),
            _ => cell.push(character),
        }
    }
    if cells.is_empty() {
        return None;
    }
    cells.push(cell);
    // The empty pieces outside the outer pipes are not columns.
    if line.ends_with('|') && cells.last().is_some_and(String::is_empty) {
        cells.pop();
    }
    if line.starts_with('|') {
        cells.remove(0);
    }
    for cell in &mut cells {
        let trimmed = cell.trim();
        if trimmed.len() != cell.len() {
            *cell = trimmed.to_owned();
        }
    }
    Some(cells)
}

/// The header cells, if `line` and the one at `next` begin a table.
fn table(source: &str, line: &str, next: usize) -> Option<(Vec<String>, usize)> {
    let header = cells(line)?;
    let (delimiter, end) = line_at(source, next)?;
    let delimiter = cells(delimiter)?;
    let valid = (1..=MAX_COLUMNS).contains(&header.len())
        && header.len() == delimiter.len()
        && delimiter.iter().all(|cell| {
            let dashes = cell.strip_prefix(':').unwrap_or(cell);
            let dashes = dashes.strip_suffix(':').unwrap_or(dashes);
            !dashes.is_empty() && dashes.bytes().all(|byte| byte == b'-')
        });
    valid.then_some((header, end))
}

fn interrupts_paragraph(source: &str, line: &str, next: usize) -> bool {
    line.trim().is_empty()
        || opening(line).is_some()
        || heading(line).is_some()
        || rule(line)
        || item(line).is_some()
        || table(source, line, next).is_some()
}

/// The lines of a code block from `position`, stopping before a closing fence.
fn code(source: &str, mut position: usize, fence: Fence, chart: bool) -> (String, usize) {
    let mut text = String::new();
    let mut lines = 0;
    while (lines < BLOCK_LINES || (chart && text.len() < 32768))
        && let Some((line, next)) = line_at(source, position)
        && !closes(line, fence)
    {
        if lines > 0 {
            text.push('\n');
        }
        text.push_str(&line[indentation(line).min(fence.indent)..]);
        lines += 1;
        position = next;
    }
    (text, position)
}

fn parse(source: &str, mut position: usize, mut state: State, blocks: &mut Vec<Parsed>) {
    while let Some((line, mut next)) = line_at(source, position) {
        if blocks.len() >= MAX_BLOCKS {
            blocks.push(Parsed {
                start: position,
                state,
                block: Rc::new(Block::Paragraph {
                    text: source[position..].to_owned(),
                    continued: false,
                }),
            });
            break;
        }
        let (start, before) = (position, state);
        let block = match state {
            State::Fence(fence) if closes(line, fence) => {
                state = State::Normal;
                position = next;
                continue;
            }
            State::Fence(fence) => {
                let (text, end) = code(source, position, fence, false);
                next = end;
                Block::Code {
                    language: String::new(),
                    text,
                    continued: true,
                }
            }
            State::Table(columns) => {
                let row = cells(line).filter(|row| row.len() <= columns && opening(line).is_none());
                let Some(mut cells) = row else {
                    state = State::Normal;
                    continue;
                };
                cells.resize(columns, String::new());
                Block::Row {
                    header: false,
                    cells,
                }
            }
            State::Normal | State::Paragraph => {
                if line.trim().is_empty() {
                    state = State::Normal;
                    position = next;
                    continue;
                }
                state = State::Normal;
                if let Some((fence, language)) = opening(line) {
                    let (text, end) =
                        code(source, next, fence, language.eq_ignore_ascii_case("chart"));
                    next = end;
                    state = State::Fence(fence);
                    Block::Code {
                        language: language.to_owned(),
                        text,
                        continued: false,
                    }
                } else if let Some((level, text)) = heading(line) {
                    Block::Heading {
                        level,
                        text: text.to_owned(),
                    }
                } else if rule(line) {
                    Block::Rule
                } else if let Some((header, end)) = table(source, line, next) {
                    next = end;
                    state = State::Table(header.len());
                    Block::Row {
                        header: true,
                        cells: header,
                    }
                } else if let Some((depth, marker, text)) = item(line) {
                    Block::Item {
                        depth,
                        marker,
                        text: text.to_owned(),
                    }
                } else {
                    let mut text = line.to_owned();
                    let mut lines = 1;
                    while lines < BLOCK_LINES
                        && let Some((line, end)) = line_at(source, next)
                        && !interrupts_paragraph(source, line, end)
                    {
                        text.push('\n');
                        text.push_str(line);
                        lines += 1;
                        next = end;
                    }
                    if lines == BLOCK_LINES {
                        state = State::Paragraph;
                    }
                    Block::Paragraph {
                        text,
                        continued: before == State::Paragraph,
                    }
                }
            }
        };
        blocks.push(Parsed {
            start,
            state: before,
            block: Rc::new(block),
        });
        position = next;
    }
}

/// What decides the views of a row. The rest of a block is bound text.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Shape {
    Paragraph { continued: bool },
    Heading(u8),
    Item(usize),
    Code { continued: bool },
    Table,
    Chart,
    Rule,
}

fn shape(block: &Block) -> Shape {
    match *block {
        Block::Paragraph { continued, .. } => Shape::Paragraph { continued },
        Block::Heading { level, .. } => Shape::Heading(level),
        Block::Item { depth, .. } => Shape::Item(depth),
        Block::Code { ref language, .. } if language.eq_ignore_ascii_case("chart") => Shape::Chart,
        Block::Code { continued, .. } => Shape::Code { continued },
        Block::Table(_) | Block::Row { .. } => Shape::Table,
        Block::Rule => Shape::Rule,
    }
}

type BlockRow = (usize, Rc<Block>);

fn row_key(row: &BlockRow) -> (usize, Shape) {
    (row.0, shape(&row.1))
}

/// A binding to one string of a block.
fn content(row: Signal<BlockRow>, pick: fn(&Block) -> Option<&str>) -> impl IntoProp<String> {
    bind(move |rt| row.with(rt, |row| pick(&row.1).unwrap_or_default().to_owned()))
}

fn body(block: &Block) -> Option<&str> {
    match block {
        Block::Paragraph { text, .. }
        | Block::Heading { text, .. }
        | Block::Item { text, .. }
        | Block::Code { text, .. } => Some(text),
        Block::Row { .. } | Block::Table(_) | Block::Rule => None,
    }
}

fn block_view(
    cx: &mut Cx,
    row: Signal<BlockRow>,
    scheme: Signal<crate::ui::theme::Look>,
    hook: &TextHook,
) -> impl View + use<> {
    let (index, shape) = row.with_untracked(cx, |row| (row.0, shape(&row.1)));
    let hooked = |part: usize| {
        let hook = Rc::clone(hook);
        move |cx: &mut Cx, node: NodeId| hook(cx, (index, part), node)
    };
    match shape {
        Shape::Paragraph { continued } => {
            vstack(mounted(text(content(row, body)).leading(1.4), hooked(0)))
                .items_stretch()
                .pt(if continued { 0.0 } else { 8.0 })
                .boxed()
        }
        Shape::Heading(level) => vstack(mounted(
            text(content(row, body))
                .text_size(match level {
                    1 => 22.0,
                    2 => 19.0,
                    3 => 17.0,
                    _ => 15.0,
                })
                .font_bold(),
            hooked(0),
        ))
        .items_stretch()
        .pt(12.0)
        .boxed(),
        Shape::Item(depth) => hstack((
            text(content(row, |block| match block {
                Block::Item { marker, .. } => Some(marker),
                _ => None,
            }))
            .shrink(0.0),
            mounted(text(content(row, body)).leading(1.4), hooked(0))
                .flex_1()
                .min_w(0.0),
        ))
        .gap(8.0)
        .pl(8.0 + 16.0 * depth as f32)
        .pt(4.0)
        .boxed(),
        Shape::Code { continued } => {
            let language = row.with_untracked(
                cx,
                |row| matches!(&*row.1, Block::Code { language, .. } if !language.is_empty()),
            );
            let label = (!continued && language).then(|| {
                let label = text(content(row, |block| match block {
                    Block::Code { language, .. } => Some(language),
                    _ => None,
                }))
                .text_size(11.0)
                .text_color(tone(scheme, |p| p.muted));
                mounted(label, hooked(LANGUAGE))
            });
            let code = vstack((
                label,
                mounted(
                    text(content(row, body))
                        .font_family("monospace")
                        .text_size(13.0),
                    hooked(0),
                ),
            ))
            .items_stretch()
            .gap(4.0)
            .px(10.0)
            .bg(tone(scheme, |p| p.window));
            // Continuations join the block above without a seam.
            vstack(if continued { code } else { code.pt(8.0) })
                .items_stretch()
                .pt(if continued { 0.0 } else { 8.0 })
                .boxed()
        }
        Shape::Table => {
            let rows = cx.signal(Vec::new());
            cx.effect(move |rt| {
                let values = row.with(rt, |row| match &*row.1 {
                    Block::Table(values) => values.clone(),
                    _ => Vec::new(),
                });
                super::set(rt, rows, values);
            });
            super::table::table(rows, scheme, index, hook.clone()).boxed()
        }
        Shape::Chart => {
            let source = cx.signal(String::new());
            cx.effect(move |rt| {
                let value = row.with(rt, |row| body(&row.1).unwrap_or_default().to_owned());
                super::set(rt, source, value);
            });
            super::chart::chart(source, scheme).boxed()
        }
        Shape::Rule => vstack(divider()).items_stretch().pt(8.0).boxed(),
    }
}

/// `block` with `hide` applied to its texts. It is copied only if one of them
/// may hold an address.
fn redact(block: Rc<Block>, mut hide: impl FnMut(&mut String)) -> Rc<Block> {
    let private = |text: &String| text.contains('@');
    let needed = match &*block {
        Block::Paragraph { text, .. } | Block::Heading { text, .. } | Block::Item { text, .. } => {
            private(text)
        }
        Block::Code { language, text, .. } => private(language) || private(text),
        Block::Row { cells, .. } => cells.iter().any(private),
        Block::Table(rows) => rows.iter().flatten().any(private),
        Block::Rule => false,
    };
    if !needed {
        return block;
    }
    let mut block = Rc::unwrap_or_clone(block);
    match &mut block {
        Block::Paragraph { text, .. } | Block::Heading { text, .. } | Block::Item { text, .. } => {
            hide(text)
        }
        Block::Code { language, text, .. } => {
            hide(language);
            hide(text);
        }
        Block::Row { cells, .. } => cells.iter_mut().for_each(hide),
        Block::Table(rows) => rows.iter_mut().flatten().for_each(hide),
        Block::Rule => {}
    }
    Rc::new(block)
}

/// The text of a transcript entry as Markdown blocks.
pub(super) fn reply(
    cx: &mut Cx,
    item: Signal<Entry>,
    scheme: Signal<crate::ui::theme::Look>,
    hook: TextHook,
) -> impl View + use<> {
    let blocks = cx.signal(Vec::new());
    let mut document = Document::default();
    // Hidden again when the row is next mounted.
    let revealed = cx.signal(BTreeSet::new());
    let addresses = cx.signal(Vec::new());
    // Runs now, and again whenever the entry or what is revealed changes.
    cx.effect(move |runtime| {
        item.with(runtime, |entry| document.update(&entry.text));
        let mut found = Vec::new();
        let mask = scheme.with(runtime, |look| look.hide_emails);
        let rows = revealed.with(runtime, |revealed| {
            let mut rows = document.rows();
            if !mask {
                return rows;
            }
            for row in &mut rows {
                row.1 = redact(Rc::clone(&row.1), |text| {
                    super::private::hide(text, revealed, &mut found);
                });
            }
            rows
        });
        super::set(runtime, blocks, rows);
        super::set(runtime, addresses, found);
    });
    let body = for_each(blocks, row_key, move |cx, row| {
        block_view(cx, row, scheme, &hook)
    })
    .flex_col()
    .items_stretch();
    vstack((body, super::private::switches(addresses, revealed, scheme))).items_stretch()
}

/// Runs `mounted` with the node of `content`, which CrownUI does not otherwise
/// give to app code.
pub(super) fn mounted<V: View>(
    content: V,
    mounted: impl FnOnce(&mut Cx, NodeId) + 'static,
) -> Element<Mounted<V, impl FnOnce(&mut Cx, NodeId) + 'static>> {
    Element::new(Mounted { content, mounted }).items_stretch()
}

pub(super) struct Mounted<V, F> {
    content: V,
    mounted: F,
}

impl<V, F> Kind for Mounted<V, F>
where
    V: View,
    F: FnOnce(&mut Cx, NodeId) + 'static,
{
    const NAME: &'static str = "mounted";

    fn mount(self, cx: &mut Cx, node: NodeId) {
        // Layout is a column by default, so this adds nothing to the height.
        let child = cx.build(self.content);
        cx.adopt_children(node, vec![child]);
        (self.mounted)(cx, child);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocks(source: &str) -> Vec<Rc<Block>> {
        let mut document = Document::default();
        document.update(source);
        document.blocks.into_iter().map(|p| p.block).collect()
    }

    fn paragraph(text: &str) -> Block {
        Block::Paragraph {
            text: text.into(),
            continued: false,
        }
    }

    fn row(header: bool, cells: &[&str]) -> Block {
        Block::Row {
            header,
            cells: cells.iter().map(|&cell| cell.to_owned()).collect(),
        }
    }

    fn assert_blocks(source: &str, expected: &[Block]) {
        let found = blocks(source);
        let found: Vec<&Block> = found.iter().map(|block| &**block).collect();
        assert_eq!(found, expected.iter().collect::<Vec<_>>(), "{source:?}");
    }

    #[test]
    fn segments_are_the_shown_texts_in_reading_order() {
        let mut document = Document::default();
        document.update("# T\n- item\n```rs\ncode\n```\na|b\n-|-\n***");
        let found: Vec<_> = document.segments().collect();
        assert_eq!(
            found,
            [
                ((0, 0), "T"),
                ((1, 0), "item"),
                ((2, LANGUAGE), "rs"),
                ((2, 0), "code"),
                ((3, 0), "a"),
                ((3, 1), "b"),
            ],
        );
    }

    #[test]
    fn table_rows_share_a_viewport_and_chart_fences_keep_long_json() {
        let mut doc = Document::default();
        doc.update("a|b\n---|---\n1|2\n3|4");
        let rows = doc.rows();
        assert_eq!(rows.len(), 1);
        assert!(matches!(&*rows[0].1,Block::Table(t) if t.len()==3));
        let chart = format!("~~~chart\n{}{}\n~~~", "\n".repeat(80), "{}");
        doc.update(&chart);
        assert_eq!(doc.rows().len(), 1);
        assert_eq!(shape(&doc.rows()[0].1), Shape::Chart);
    }

    #[test]
    fn reads_headings_lists_and_rules() {
        assert_blocks(
            "## Title ##\n- one\n  2) two\n- [x] done\n* * *\n#tag\n-1",
            &[
                Block::Heading {
                    level: 2,
                    text: "Title".into(),
                },
                Block::Item {
                    depth: 0,
                    marker: "•".into(),
                    text: "one".into(),
                },
                Block::Item {
                    depth: 1,
                    marker: "2)".into(),
                    text: "two".into(),
                },
                Block::Item {
                    depth: 0,
                    marker: "☑".into(),
                    text: "done".into(),
                },
                Block::Rule,
                paragraph("#tag\n-1"),
            ],
        );
    }

    #[test]
    fn fences_keep_markdown_and_html_literal() {
        assert_blocks(
            "````rust\n# no\n```\n<b>\n````\nafter",
            &[
                Block::Code {
                    language: "rust".into(),
                    text: "# no\n```\n<b>".into(),
                    continued: false,
                },
                paragraph("after"),
            ],
        );
    }

    #[test]
    fn reads_tables_and_leaves_lone_pipes_alone() {
        assert_blocks(
            "a | b\n|:--|--:|\n| x\\|y |\n1 | 2 | 3\n\nc | d",
            &[
                row(true, &["a", "b"]),
                row(false, &["x|y", ""]),
                paragraph("1 | 2 | 3"),
                paragraph("c | d"),
            ],
        );
    }

    #[test]
    fn oversized_input_keeps_the_content_with_bounded_views() {
        let text = "- entry\n".repeat(10000);
        let mut doc = Document::default();
        doc.update(&text);
        doc.update(&format!("{text}tail"));
        assert_eq!(doc.blocks.len(), MAX_BLOCKS + 1);
        assert_eq!(
            *doc.blocks[MAX_BLOCKS].block,
            paragraph(&format!("{}tail", &text[8 * MAX_BLOCKS..]))
        );
        assert!(cells(&"|".repeat(100000)).is_none());
        assert_eq!(*blocks("a|b\n---|---\n1|2|3")[1], paragraph("1|2|3"));
    }

    #[test]
    fn streaming_matches_reading_the_whole_reply() {
        let long_code: String = (0..150).map(|line| format!("line {line}\n")).collect();
        let long_text: String = (0..140).map(|line| format!("word {line}\n")).collect();
        let source = format!(
            "# Héading\r\ntext\n#\n#x\n\n- a\n\n| h | i |\n|---|---|\n| 1 | 2 |\nend\n\
             p\nq | r\n-|-\n\n~~~sh\n{long_code}~~~\n{long_text}***\n```\nopen"
        );
        let mut grown = Document::default();
        let ends = source.char_indices().map(|(at, c)| at + c.len_utf8());
        for end in ends {
            grown.update(&source[..end]);
            let found: Vec<_> = grown.blocks.iter().map(|p| p.block.clone()).collect();
            assert_eq!(found, blocks(&source[..end]), "at byte {end}");
        }
    }

    #[test]
    fn settled_blocks_are_kept_and_replaced_text_is_reread() {
        let mut document = Document::default();
        document.update("# One\n\ntwo\nthree\n");
        let first = Rc::clone(&document.blocks[0].block);
        assert!(document.update("# One\n\ntwo\nthree\nfour"));
        assert!(Rc::ptr_eq(&first, &document.blocks[0].block));
        assert!(!document.update("# One\n\ntwo\nthree\nfour"));
        assert!(document.update("other"));
        assert_eq!(document.blocks.len(), 1);
    }
}
