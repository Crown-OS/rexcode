//! Block-level Markdown for assistant replies.
//!
//! Replies are untrusted. Everything is shown as plain text: nothing here is
//! clickable or fetched, and HTML and inline markers appear as written. The one
//! exception is email addresses, which [`super::private`] hides until asked.
//! Display math, in `$$` or a `math` fence, is typeset by [`super::math`].
//! Links to project files are listed separately by [`super::file_links`], and
//! links to web pages by [`super::web_links`].
//! An image alone on its line is a block of its own, and one among words is a
//! run of its text. Both are shown as written here (project pictures are drawn
//! under the reply), and Find skips them.
//!
//! A reply streams in, so [`Document`] keeps the blocks which later text cannot
//! change and reparses only the tail. Long code, paragraphs and tables are
//! divided into several blocks to keep that tail short. Text appended to an
//! unfinished line which can no longer change its meaning is added to the last
//! block without parsing anything, so a huge single line stays cheap.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::ops::Range;
use std::rc::Rc;

use crownui::ext::{Kind, NodeId};
use crownui::prelude::*;

use super::theme::tone;
use super::theme::typography::{code_font, sized};
use crate::present::Entry;

/// The most lines one code or paragraph block holds.
const BLOCK_LINES: usize = 64;
// Virtualization is per message. Bound the number of mounted descendants.
const MAX_BLOCKS: usize = 256;
/// Bound metadata even when a 4 MiB file consists of tiny list items.
const MAX_FILE_BLOCKS: usize = 8192;
/// The height a file's block is taken to have until it is laid out.
const BLOCK_ESTIMATE: f32 = 32.0;
/// Wider tables are shown as written.
const MAX_COLUMNS: usize = 16;
/// Deeper list items are indented no further.
const MAX_DEPTH: usize = 6;
/// The most parser rows, header included, that one table view is given.
const TABLE_ROWS: usize = 200;
/// The longest image alt text and destination. Longer ones are plain words.
const MAX_ALT: usize = 512;
const MAX_TARGET: usize = 1024;
/// No longer line is a picture block.
const MAX_PICTURE: usize = 2 * (MAX_ALT + MAX_TARGET);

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
    /// A `mermaid` fence which has closed. Until then it is [`Block::Code`].
    Diagram {
        language: String,
        text: String,
    },
    /// One table row. Columns share the width equally, so rows line up without
    /// knowing about each other.
    Row {
        header: bool,
        cells: Vec<String>,
    },
    Rule,
    /// Display math as written, from its opening `$$`. It may be unclosed.
    Math(String),
    /// An image alone on its line, as written. [`Document::rows`] joins
    /// neighbouring ones, one to a line.
    Picture(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Fence {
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
    /// Where the last line of `source` begins.
    line_start: usize,
    /// Cache the delimiter scan so a streamed paragraph need only inspect new bytes.
    line_has_math: bool,
    blocks: Vec<Parsed>,
    /// Grouped tables and pictures by the index of their first block, with their
    /// block count. An unchanged group is handed out again instead of copied.
    groups: HashMap<usize, (usize, Rc<Block>)>,
    /// Allow a larger block budget for virtualized file previews.
    file_preview: bool,
}

/// One text node of a reply: the index of its block, and which of the block's
/// texts it is.
pub(super) type Segment = (usize, usize);

/// Told the node of every text which [`Document::segments`] lists, as it mounts.
pub(super) type TextHook = Rc<dyn Fn(&mut Cx, Segment, NodeId)>;

/// The part of a code block's language label. Its code is part 0.
const LANGUAGE: usize = 1;

impl Document {
    /// The searchable parts of the texts as they are shown, in reading order,
    /// each with the byte it starts at in its text. List markers and pictures
    /// are left out, so a text holding pictures comes in several parts.
    pub(super) fn segments(&self) -> impl Iterator<Item = (Segment, usize, &str)> {
        self.blocks.iter().enumerate().flat_map(|(index, parsed)| {
            let (label, body, cells): (Option<&str>, Option<&str>, &[String]) = match &*parsed.block
            {
                // A formula has no language label to show.
                Block::Code { language, text, .. } | Block::Diagram { language, text } => (
                    (!is_math(language)).then_some(language.as_str()),
                    Some(text),
                    &[],
                ),
                Block::Row { cells, .. } => (None, None, cells),
                Block::Picture(_) => (None, None, &[]),
                block => (None, body(block), &[]),
            };
            // The block past the limit is raw source, code included.
            let prose = index < self.limit()
                && matches!(
                    *parsed.block,
                    Block::Paragraph { .. }
                        | Block::Heading { .. }
                        | Block::Item { .. }
                        | Block::Row { .. }
                );
            let label = label.map(|label| ((index, LANGUAGE), label));
            let body = body.map(|body| ((index, 0), body));
            let cells = cells.iter().enumerate();
            let cells = cells.map(move |(column, cell)| ((index, column), cell.as_str()));
            label
                .into_iter()
                .chain(body)
                .chain(cells)
                .flat_map(move |(segment, text)| {
                    let found = if prose { pictures(text) } else { Vec::new() };
                    let mut from = 0;
                    let ends = found
                        .into_iter()
                        .chain(std::iter::once(text.len()..text.len()));
                    ends.map(move |picture| {
                        let part = (segment, from, &text[from..picture.start]);
                        from = picture.end;
                        part
                    })
                })
        })
    }

    /// The most blocks read before the rest is kept as written.
    fn limit(&self) -> usize {
        if self.file_preview {
            MAX_FILE_BLOCKS
        } else {
            MAX_BLOCKS
        }
    }

    /// Returns whether the source changed.
    pub(super) fn update(&mut self, text: &str) -> bool {
        let Some(added) = text.strip_prefix(self.source.as_str()) else {
            self.source.clear();
            self.line_start = 0;
            self.line_has_math = false;
            self.push_source(text);
            self.blocks.clear();
            self.groups.clear();
            let limit = self.limit();
            parse(&self.source, 0, State::Normal, &mut self.blocks, limit);
            return true;
        };
        if added.is_empty() {
            return false;
        }
        if self.extends_last_block(added)
            && let Some(last) = self.blocks.last_mut()
        {
            extend(&mut last.block, added);
            self.push_source(added);
            return true;
        }
        // Where a block begins depends on at most its first two lines. Once
        // both are complete, appended text cannot move that boundary.
        let restart = self.blocks.iter().rposition(|parsed| {
            self.source[parsed.start..]
                .match_indices('\n')
                .nth(1)
                .is_some()
        });
        let (index, start, state) = restart.map_or((0, 0, State::Normal), |index| {
            let Parsed { start, state, .. } = self.blocks[index];
            (index, start, state)
        });
        let old = self.blocks.split_off(index);
        self.push_source(added);
        let limit = self.limit();
        parse(&self.source, start, state, &mut self.blocks, limit);
        // Keep the identity of blocks which were reread as they were, so that
        // their views are left alone.
        let mut unchanged = index;
        for (at, (new, old)) in (index..).zip(self.blocks[index..].iter_mut().zip(old)) {
            if new.block == old.block {
                new.block = old.block;
                if unchanged == at {
                    unchanged += 1;
                }
            }
        }
        self.groups
            .retain(|first, (count, _)| first + *count <= unchanged);
        true
    }

    fn push_source(&mut self, added: &str) {
        if let Some(end) = added.rfind('\n') {
            self.line_start = self.source.len() + end + 1;
            self.line_has_math = added[end + 1..].contains("$$");
        } else if !self.line_has_math {
            self.line_has_math =
                (self.source.ends_with('$') && added.starts_with('$')) || added.contains("$$");
        }
        self.source.push_str(added);
    }

    /// Whether appending `added` only lengthens the text of the last block, so
    /// that a full parse would give the same blocks.
    fn extends_last_block(&self, added: &str) -> bool {
        let Some(last) = self.blocks.last() else {
            return false;
        };
        // The block for everything past the limit holds the source as it is.
        let overflow = self.blocks.len() > self.limit();
        if overflow
            && self.source[last.start..]
                .match_indices('\n')
                .nth(1)
                .is_some()
        {
            return true;
        }
        // A carriage return is only dropped while it ends its line.
        if added.contains(['\n', '\r']) || self.source.ends_with('\r') {
            return false;
        }
        let line = &self.source[self.line_start..];
        match &*last.block {
            // A new pipe can turn a line after a table into one of its rows.
            // Dollars can split a line around display math, and what follows
            // the formula is then read on its own.
            Block::Paragraph { .. } => {
                !added.contains(['|', '$']) && settled(line) && !self.line_has_math
            }
            Block::Code { .. } => {
                let fence = match last.state {
                    State::Fence(fence) => Some(fence),
                    // Appending to the opening line changes the language.
                    _ if self.line_start <= last.start => None,
                    _ => line_at(&self.source, last.start)
                        .and_then(|(line, _)| opening(line))
                        .map(|(fence, _)| fence),
                };
                // Such a line can never close the fence.
                fence.is_some_and(|fence| {
                    line.chars()
                        .any(|c| !c.is_whitespace() && c != char::from(fence.mark))
                })
            }
            _ => false,
        }
    }

    fn rows(&mut self) -> Vec<BlockRow> {
        // Keep parser rows separate so a streamed cell only reparses the tail.
        // Group adjacent rows into a shared viewport for layout and panning.
        let mut items: Vec<BlockRow> = Vec::with_capacity(self.blocks.len());
        let mut index = 0;
        while let Some(parsed) = self.blocks.get(index) {
            let rest = self.blocks[index + 1..].iter();
            let count = match *parsed.block {
                Block::Row { .. } => {
                    let body = rest
                        .take(TABLE_ROWS - 1)
                        .take_while(|next| matches!(*next.block, Block::Row { header: false, .. }));
                    1 + body.count()
                }
                Block::Picture(_) => {
                    let more = rest.take_while(|next| matches!(*next.block, Block::Picture(_)));
                    1 + more.count()
                }
                _ => 1,
            };
            // A lone block other than a table row needs no grouping.
            if count == 1 && !matches!(*parsed.block, Block::Row { .. }) {
                items.push((index, Rc::clone(&parsed.block)));
                index += 1;
                continue;
            }
            let group = match self.groups.get(&index) {
                Some((cached, group)) if *cached == count => Rc::clone(group),
                _ => {
                    let members = &self.blocks[index..index + count];
                    let group = Rc::new(if matches!(*parsed.block, Block::Picture(_)) {
                        let written: Vec<_> =
                            members.iter().filter_map(|p| body(&p.block)).collect();
                        Block::Picture(written.join("\n"))
                    } else {
                        let cells = members.iter().filter_map(|p| match &*p.block {
                            Block::Row { cells, .. } => Some(cells.clone()),
                            _ => None,
                        });
                        Block::Table(cells.collect())
                    });
                    self.groups.insert(index, (count, Rc::clone(&group)));
                    group
                }
            };
            items.push((index, group));
            index += count;
        }
        items
    }
}

/// Appends to the text of a paragraph or code block, copying it at most once
/// when a view still holds the block.
fn extend(block: &mut Rc<Block>, added: &str) {
    if let Some(Block::Paragraph { text, .. } | Block::Code { text, .. }) = Rc::get_mut(block) {
        text.push_str(added);
        return;
    }
    let grown = match &**block {
        Block::Paragraph { text, continued } => Block::Paragraph {
            text: [text.as_str(), added].concat(),
            continued: *continued,
        },
        Block::Code {
            language,
            text,
            continued,
        } => Block::Code {
            language: language.clone(),
            text: [text.as_str(), added].concat(),
            continued: *continued,
        },
        _ => return,
    };
    *block = Rc::new(grown);
}

/// Whether nothing appended to this line can make it other than paragraph text,
/// or the delimiter row of a table. It usually looks only at the first few
/// characters.
fn settled(line: &str) -> bool {
    let plain = |c: char| !c.is_whitespace() && !matches!(c, '-' | ':' | '|');
    if !line.chars().any(plain) {
        return false;
    }
    let bytes = line.trim_start().as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    let run = |wanted: fn(u8, u8) -> bool| {
        bytes
            .iter()
            .take_while(|&&byte| wanted(byte, first))
            .count()
    };
    let spaced = |at: usize| matches!(bytes.get(at), None | Some(b' ' | b'\t'));
    match first {
        b'`' | b'~' => {
            let marks = run(|byte, first| byte == first);
            marks < 3 && bytes.len() > marks
        }
        b'$' => bytes.get(1).is_some_and(|&byte| byte != b'$'),
        // A picture block, unless words follow the image or the line is too long.
        b'!' => match bytes.get(1) {
            Some(b'[') => {
                let line = line.trim();
                line.len() > MAX_PICTURE || image(line).is_some_and(|used| used < line.len())
            }
            next => next.is_some(),
        },
        b'#' => {
            let marks = run(|byte, first| byte == first);
            marks < bytes.len() && (marks > 6 || !spaced(marks))
        }
        // Neither a list item nor a rule.
        b'-' | b'*' | b'_' | b'+' => {
            !spaced(1)
                && (first == b'+'
                    || bytes
                        .iter()
                        .any(|&byte| byte != first && !matches!(byte, b' ' | b'\t')))
        }
        b'0'..=b'9' => {
            let digits = run(|byte, _| byte.is_ascii_digit());
            match bytes.get(digits) {
                None => false,
                Some(b'.' | b')') => !spaced(digits + 1),
                Some(_) => true,
            }
        }
        _ => true,
    }
}

/// The length of the image `![alt](destination "title")` which starts `text`.
/// It is on one line, and the work is bounded by the limits on its parts.
fn image(text: &str) -> Option<usize> {
    let alt = text.strip_prefix("![")?;
    let mut depth = 0_usize;
    let mut escaped = false;
    let end = alt.bytes().take(MAX_ALT + 1).position(|byte| {
        match byte {
            b'\n' => return true,
            _ if escaped => escaped = false,
            b'\\' => escaped = true,
            b'[' => depth += 1,
            b']' if depth == 0 => return true,
            b']' => depth -= 1,
            _ => {}
        }
        false
    })?;
    let after = alt[end..].strip_prefix("](")?;
    let after = &after[..after.floor_char_boundary(MAX_TARGET + MAX_ALT)];
    let (target, at) = if let Some(angled) = after.strip_prefix('<') {
        let close = angled.find(['>', '\n'])?;
        angled[close..].starts_with('>').then_some(())?;
        (&angled[..close], close + 2)
    } else {
        let mut depth = 0_usize;
        let close = after.bytes().position(|byte| match byte {
            b'(' => {
                depth += 1;
                false
            }
            b')' if depth == 0 => true,
            b')' => {
                depth -= 1;
                false
            }
            byte => byte.is_ascii_whitespace(),
        })?;
        (&after[..close], close)
    };
    let blank = [' ', '\t'];
    let mut tail = after[at..].trim_start_matches(blank);
    if let Some(quote @ ('"' | '\'')) = tail.chars().next() {
        let close = tail[1..].find([quote, '\n'])?;
        tail = tail[close + 1..]
            .strip_prefix(quote)?
            .trim_start_matches(blank);
    }
    let tail = tail.strip_prefix(')')?;
    let used = "![".len() + end + "](".len() + after.len() - tail.len();
    (!target.is_empty() && target.len() <= MAX_TARGET).then_some(used)
}

/// The line as a picture block, if an image is all it holds.
fn alone(line: &str) -> Option<&str> {
    let line = line.trim();
    (line.len() <= MAX_PICTURE && image(line) == Some(line.len())).then_some(line)
}

/// Where the images among the words of `text` are, outside code spans. Takes
/// time linear in the length of `text`.
fn pictures(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    if !text.contains("![") {
        return found;
    }
    let bytes = text.as_bytes();
    let run = |at: usize| bytes[at..].iter().take_while(|&&byte| byte == b'`').count();
    // Where the runs of backticks of each length start, so that the end of a
    // code span is found without scanning ahead for every opening run.
    let mut runs: HashMap<usize, VecDeque<usize>> = HashMap::new();
    let mut at = 0;
    while at < bytes.len() {
        let length = run(at);
        if length > 0 {
            runs.entry(length).or_default().push_back(at);
        }
        at += length.max(1);
    }
    at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 2,
            b'`' => {
                let length = run(at);
                at += length;
                if let Some(starts) = runs.get_mut(&length) {
                    while starts.front().is_some_and(|&start| start < at) {
                        starts.pop_front();
                    }
                    // An unmatched run is literal.
                    if let Some(&close) = starts.front() {
                        at = close + length;
                    }
                }
            }
            b'!' => match image(&text[at..]) {
                Some(used) => {
                    found.push(at..at + used);
                    at += used;
                }
                None => at += 1,
            },
            _ => at += 1,
        }
    }
    found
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
pub(super) fn opening(line: &str) -> Option<(Fence, &str)> {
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

pub(super) fn closes(line: &str, fence: Fence) -> bool {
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
        || starts_math(line)
        || alone(line).is_some()
        || table(source, line, next).is_some()
}

fn is_math(language: &str) -> bool {
    language.eq_ignore_ascii_case("math")
}

fn starts_math(line: &str) -> bool {
    line.trim_start().starts_with("$$")
}

/// Where display math begins inside a line of text: at a `$$` outside code spans
/// which closes on the same line, or which ends it.
fn math_within(line: &str) -> Option<usize> {
    if !line.contains("$$") {
        return None;
    }
    let bytes = line.as_bytes();
    let run = |at: usize| bytes[at..].iter().take_while(|&&byte| byte == b'`').count();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 2,
            b'`' => {
                let length = run(at);
                let mut close = at + length;
                while close < bytes.len() && run(close) != length {
                    close += run(close).max(1);
                }
                // An unmatched run is literal.
                at = if close < bytes.len() {
                    close + length
                } else {
                    at + length
                };
            }
            b'$' if bytes.get(at + 1) == Some(&b'$') => {
                let rest = &line[at + 2..];
                let closed = rest
                    .find("$$")
                    .is_some_and(|end| !rest[..end].trim().is_empty());
                return (closed || rest.trim().is_empty()).then_some(at);
            }
            _ => at += 1,
        }
    }
    None
}

/// The display math block at `position`, and where parsing goes on. It ends with
/// its closing `$$`, or unclosed before a blank line or a fence.
fn display_math(source: &str, position: usize) -> Option<(String, usize)> {
    let (line, mut next) = line_at(source, position)?;
    let first = line.trim_start();
    // Past the closing delimiter and the spaces after it.
    let after = |from: usize, line: &str, end: usize| {
        let rest = &line[end..];
        from + line.len() - rest.trim_start_matches([' ', '\t']).len()
    };
    if let Some(end) = first.get(2..)?.find("$$") {
        let end = end + 4;
        let start = position + line.len() - first.len();
        return Some((first[..end].to_owned(), after(start, first, end)));
    }
    let mut text = first.to_owned();
    let mut lines = 1;
    while lines < BLOCK_LINES
        && let Some((line, end)) = line_at(source, next)
        && !line.trim().is_empty()
        && opening(line).is_none()
    {
        text.push('\n');
        if let Some(close) = line.find("$$") {
            text.push_str(&line[..close + 2]);
            return Some((text, after(next, line, close + 2)));
        }
        text.push_str(line);
        lines += 1;
        next = end;
    }
    Some((text, next))
}

/// The lines of a code block from `position`, stopping before a closing fence.
fn code(source: &str, mut position: usize, fence: Fence, whole: bool) -> (String, usize) {
    let mut text = String::new();
    let mut lines = 0;
    while (lines < BLOCK_LINES || (whole && text.len() < 32768))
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

fn parse(
    source: &str,
    mut position: usize,
    mut state: State,
    blocks: &mut Vec<Parsed>,
    limit: usize,
) {
    while let Some((line, mut next)) = line_at(source, position) {
        if blocks.len() >= limit {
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
                    let diagram = language.eq_ignore_ascii_case("mermaid");
                    let whole =
                        diagram || language.eq_ignore_ascii_case("chart") || is_math(language);
                    let (text, end) = code(source, next, fence, whole);
                    next = end;
                    state = State::Fence(fence);
                    let language = language.to_owned();
                    if diagram && line_at(source, end).is_some_and(|(line, _)| closes(line, fence))
                    {
                        Block::Diagram { language, text }
                    } else {
                        Block::Code {
                            language,
                            text,
                            continued: false,
                        }
                    }
                } else if let Some((level, text)) = heading(line) {
                    Block::Heading {
                        level,
                        text: text.to_owned(),
                    }
                } else if rule(line) {
                    Block::Rule
                } else if starts_math(line)
                    && let Some((math, end)) = display_math(source, position)
                {
                    next = end;
                    Block::Math(math)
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
                } else if let Some(picture) = alone(line) {
                    Block::Picture(picture.to_owned())
                } else {
                    let cut = math_within(line);
                    let mut text = cut.map_or(line, |at| line[..at].trim_end()).to_owned();
                    let mut lines = 1;
                    if let Some(at) = cut {
                        next = position + at;
                    }
                    while cut.is_none()
                        && lines < BLOCK_LINES
                        && let Some((line, end)) = line_at(source, next)
                        && !interrupts_paragraph(source, line, end)
                    {
                        text.push('\n');
                        lines += 1;
                        if let Some(at) = math_within(line) {
                            text.push_str(line[..at].trim_end());
                            next += at;
                            // The formula ends this paragraph, however long.
                            lines = 0;
                            break;
                        }
                        text.push_str(line);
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
    Math { fenced: bool },
    Diagram,
    Rule,
    Picture,
}

fn shape(block: &Block) -> Shape {
    match *block {
        Block::Paragraph { continued, .. } => Shape::Paragraph { continued },
        Block::Heading { level, .. } => Shape::Heading(level),
        Block::Item { depth, .. } => Shape::Item(depth),
        Block::Code { ref language, .. } if language.eq_ignore_ascii_case("chart") => Shape::Chart,
        Block::Code { ref language, .. } if is_math(language) => Shape::Math { fenced: true },
        Block::Code { continued, .. } => Shape::Code { continued },
        Block::Math(_) => Shape::Math { fenced: false },
        Block::Diagram { .. } => Shape::Diagram,
        Block::Table(_) | Block::Row { .. } => Shape::Table,
        Block::Rule => Shape::Rule,
        Block::Picture(_) => Shape::Picture,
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
        | Block::Code { text, .. }
        | Block::Math(text)
        | Block::Picture(text)
        | Block::Diagram { text, .. } => Some(text),
        Block::Row { .. } | Block::Table(_) | Block::Rule => None,
    }
}

/// The text of a block, for views which take it as a signal.
fn body_signal(cx: &mut Cx, row: Signal<BlockRow>) -> Signal<String> {
    let source = cx.signal(String::new());
    cx.effect(move |rt| {
        let value = row.with(rt, |row| body(&row.1).unwrap_or_default().to_owned());
        super::set(rt, source, value);
    });
    source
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
                .text_size(sized(match level {
                    1 => 22.0,
                    2 => 19.0,
                    3 => 17.0,
                    _ => 15.0,
                }))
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
                .text_size(sized(11.0))
                .text_color(tone(scheme, |p| p.muted));
                mounted(label, hooked(LANGUAGE))
            });
            let code = vstack((
                label,
                mounted(
                    text(content(row, body))
                        .modifier(code_font())
                        .text_size(sized(13.0)),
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
        Shape::Chart => super::chart::chart(body_signal(cx, row), scheme).boxed(),
        Shape::Math { fenced } => {
            let source = body_signal(cx, row);
            // Find jumps to the formula as a whole.
            mounted(super::math::math(source, fenced, scheme), hooked(0)).boxed()
        }
        Shape::Diagram => {
            let source = cx.signal(String::new());
            cx.effect(move |rt| {
                let value = row.with(rt, |row| body(&row.1).unwrap_or_default().to_owned());
                super::set(rt, source, value);
            });
            let language = row.with_untracked(cx, |row| match &*row.1 {
                Block::Diagram { language, .. } => language.clone(),
                _ => String::new(),
            });
            let part = (index, LANGUAGE);
            vstack(super::mermaid::diagram(
                source,
                language,
                scheme,
                part,
                Rc::clone(hook),
            ))
            .items_stretch()
            .pt(8.0)
            .boxed()
        }
        Shape::Rule => vstack(divider()).items_stretch().pt(8.0).boxed(),
        // Only as written: the gallery under the reply does the drawing.
        Shape::Picture => vstack(text(content(row, body)).leading(1.4))
            .items_stretch()
            .pt(8.0)
            .boxed(),
    }
}

/// `block` with `hide` applied to its texts. It is copied only if one of them
/// may hold an address.
fn redact(block: Rc<Block>, mut hide: impl FnMut(&mut String)) -> Rc<Block> {
    let private = |text: &String| text.contains('@');
    let needed = match &*block {
        Block::Paragraph { text, .. }
        | Block::Heading { text, .. }
        | Block::Item { text, .. }
        | Block::Math(text)
        | Block::Picture(text) => private(text),
        Block::Code { language, text, .. } | Block::Diagram { language, text } => {
            private(language) || private(text)
        }
        Block::Row { cells, .. } => cells.iter().any(private),
        Block::Table(rows) => rows.iter().flatten().any(private),
        Block::Rule => false,
    };
    if !needed {
        return block;
    }
    let mut block = Rc::unwrap_or_clone(block);
    match &mut block {
        Block::Paragraph { text, .. }
        | Block::Heading { text, .. }
        | Block::Item { text, .. }
        | Block::Math(text)
        | Block::Picture(text) => hide(text),
        Block::Code { language, text, .. } | Block::Diagram { language, text } => {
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
    let shown = shown_rows(cx, Document::default(), scheme, move |runtime, document| {
        item.with(runtime, |entry| document.update(&entry.text));
    });
    let body = for_each(shown.rows, row_key, move |cx, row| {
        block_view(cx, row, scheme, &hook)
    })
    .flex_col()
    .items_stretch();
    let switches = super::private::switches(shown.addresses, shown.revealed, scheme);
    vstack((body, switches)).items_stretch()
}

/// A whole file as Markdown blocks in a scrolling list of its own, which mounts
/// only the blocks in view. The tail past the file budget stays as raw source.
///
/// What a block's views hold, such as how far a table is panned, is lost when
/// the block scrolls out of view.
pub(super) fn file(
    cx: &mut Cx,
    source: Signal<String>,
    scheme: Signal<crate::ui::theme::Look>,
) -> impl View + use<> {
    let document = Document {
        file_preview: true,
        ..Document::default()
    };
    let shown = shown_rows(cx, document, scheme, move |runtime, document| {
        source.with(runtime, |text| document.update(text));
    });
    let hook: TextHook = Rc::new(|_, _, _| {});
    let list = variable_list(
        shown.rows,
        row_key,
        BLOCK_ESTIMATE,
        move |cx, row: Signal<BlockRow>| {
            vstack(block_view(cx, row, scheme, &hook))
                .items_stretch()
                .px(10.0)
        },
    )
    .flex_1()
    .min_h(0.0);
    let switches = super::private::switches(shown.addresses, shown.revealed, scheme);
    vstack((list, vstack(switches).shrink(0.0).px(10.0)))
        .items_stretch()
        .flex_1()
        .min_h(0.0)
        .py(10.0)
}

/// The rows of a document with addresses masked, and what reveals them.
struct Shown {
    rows: Signal<Vec<BlockRow>>,
    addresses: Signal<Vec<String>>,
    revealed: Signal<BTreeSet<String>>,
}

fn shown_rows(
    cx: &mut Cx,
    mut document: Document,
    scheme: Signal<crate::ui::theme::Look>,
    mut update: impl FnMut(&mut Runtime, &mut Document) + 'static,
) -> Shown {
    let blocks = cx.signal(Vec::new());
    // Hidden again when the row is next mounted.
    let revealed = cx.signal(BTreeSet::new());
    let addresses = cx.signal(Vec::new());
    // Runs now, and again whenever the source or what is revealed changes.
    cx.effect(move |runtime| {
        update(runtime, &mut document);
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
    Shown {
        rows: blocks,
        addresses,
        revealed,
    }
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
        let found: Vec<_> = document
            .segments()
            .map(|(at, _, text)| (at, text))
            .collect();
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
    fn a_mermaid_fence_is_code_until_it_closes() {
        let mut document = Document::default();
        let mut source = "```mermaid\nflowchart TD\nA-->B\n".to_owned();
        for (piece, closed) in [("", false), ("``", false), ("`", true), ("\n", true)] {
            source.push_str(piece);
            document.update(&source);
            let found = shape(&document.rows()[0].1);
            assert_eq!(found == Shape::Diagram, closed, "{source:?}");
        }
        assert_streams(
            "~~~mermaid\ngraph LR",
            ["\n", "~~~", "x", "\n", "~~~", "\nafter"],
        );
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
    fn reads_display_math_and_leaves_code_and_prices_alone() {
        let math = |source: &str| Block::Math(source.into());
        assert_blocks(
            "Say $x^2$ here.\n$$\\frac{a}{b}$$\nIt costs $5 and $10, or \\$$3.",
            &[
                paragraph("Say $x^2$ here."),
                math("$$\\frac{a}{b}$$"),
                paragraph("It costs $5 and $10, or \\$$3."),
            ],
        );
        assert_blocks(
            "before $$x$$ after",
            &[paragraph("before"), math("$$x$$"), paragraph("after")],
        );
        assert_blocks(
            "so $$\n  x + 1\n$$\n\n$$\\frac{1}{\n\nnext",
            &[
                paragraph("so"),
                math("$$\n  x + 1\n$$"),
                math("$$\\frac{1}{"),
                paragraph("next"),
            ],
        );
        for literal in ["so $$\\frac{1}{", "and `a $$b$$` c", "a $ b $ c"] {
            assert_blocks(literal, &[paragraph(literal)]);
        }
        assert!(matches!(
            &*blocks("```sh\necho $$x$$\n```")[0],
            Block::Code { .. }
        ));
    }

    #[test]
    fn math_fences_are_formulas_without_a_language_label() {
        let mut document = Document::default();
        document.update("```math\nx^2\n```");
        assert_eq!(shape(&document.rows()[0].1), Shape::Math { fenced: true });
        let found: Vec<_> = document.segments().collect();
        assert_eq!(found, [((0, 0), 0, "x^2")]);
    }

    #[test]
    fn a_picture_alone_on_its_line_is_a_block() {
        let picture = |source: &str| Block::Picture(source.into());
        let (a, b) = ("![a](a.png)", "![b](b.png \"t\")");
        assert_blocks(
            &format!("Here it is:\n{a}\nAfter."),
            &[paragraph("Here it is:"), picture(a), paragraph("After.")],
        );
        assert_blocks(&format!("{a}\n{b}"), &[picture(a), picture(b)]);
        assert_blocks(
            &format!("{a}\n\nAfter."),
            &[picture(a), paragraph("After.")],
        );
        assert!(matches!(
            &*blocks(&format!("```\n{a}\n```"))[0],
            Block::Code { .. }
        ));
        for words in ["![a](a.png) and", "![a]()", "![a](a b)", "\\![a](a.png)"] {
            assert_blocks(words, &[paragraph(words)]);
        }
    }

    #[test]
    fn neighbouring_pictures_are_drawn_as_one_block() {
        let mut document = Document::default();
        document.update("![a](a.png)\n\n![b](b.png)\n\nWords.\n\n![c](c.png)");
        let rows = document.rows();
        let found: Vec<_> = rows.iter().map(|row| &*row.1).collect();
        assert_eq!(
            found,
            [
                &Block::Picture("![a](a.png)\n![b](b.png)".into()),
                &paragraph("Words."),
                &Block::Picture("![c](c.png)".into()),
            ],
        );
        assert!(Rc::ptr_eq(&rows[0].1, &document.rows()[0].1));
    }

    #[test]
    fn pictures_among_words_are_runs_outside_code() {
        let text = "é ![a URL](https://e.com/x.png) and `![c](c.png)` ``![d](d.png)";
        let found: Vec<_> = pictures(text).into_iter().map(|at| &text[at]).collect();
        assert_eq!(found, ["![a URL](https://e.com/x.png)", "![d](d.png)"]);
        assert!(pictures(&"![x](".repeat(20_000)).is_empty());
        assert!(pictures(&"![`".repeat(20_000)).is_empty());
    }

    #[test]
    fn streamed_pictures_match_reading_the_whole_reply() {
        let source = "p\n![a](a.png)\n![b](b.png) c\n![d](<d e.png> 'f')  \r\n![e](e.png)x\nq";
        let pieces = source.char_indices();
        assert_streams("", pieces.map(|(at, c)| &source[at..at + c.len_utf8()]));
    }

    #[test]
    fn streamed_math_matches_reading_the_whole_reply() {
        for source in [
            "a $$x$$ - b\ntext `$$` more $$\ny\n$$ tail\n$$z\n\n$$w$$",
            "a $$x$$ ``` \n$$\n```\n$$",
            "h | $$i$$\n--|--\n1 | 2",
        ] {
            let pieces = source.char_indices();
            assert_streams("", pieces.map(|(at, c)| &source[at..at + c.len_utf8()]));
        }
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
    fn a_file_preview_parses_beyond_the_reply_limit() {
        let mut document = Document {
            file_preview: true,
            ..Document::default()
        };
        let mut source = "- entry\n".repeat(MAX_BLOCKS * 2);
        document.update(&source);
        source.push_str("# End");
        document.update(&source);
        assert_eq!(document.rows().len(), MAX_BLOCKS * 2 + 1);
        assert_eq!(
            *document.blocks[MAX_BLOCKS * 2].block,
            Block::Heading {
                level: 1,
                text: "End".into(),
            }
        );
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

    /// Streams `source` in the given pieces, comparing every step with a fresh
    /// parse. The rows are held between steps, as the views hold them.
    fn assert_streams<'a>(start: &str, pieces: impl IntoIterator<Item = &'a str>) {
        fn parsed(document: &Document) -> Vec<(usize, State, &Block)> {
            let blocks = document.blocks.iter();
            blocks.map(|p| (p.start, p.state, &*p.block)).collect()
        }
        let mut source = start.to_owned();
        let mut grown = Document::default();
        grown.update(&source);
        let mut _held = grown.rows();
        for piece in pieces {
            source.push_str(piece);
            grown.update(&source);
            let mut fresh = Document::default();
            fresh.update(&source);
            assert_eq!(parsed(&grown), parsed(&fresh), "{source:?}");
            assert_eq!(grown.line_start, fresh.line_start, "{source:?}");
            let rows = grown.rows();
            assert_eq!(rows, fresh.rows(), "{source:?}");
            // Segments slice block texts around pictures.
            assert!(grown.segments().eq(fresh.segments()), "{source:?}");
            _held = rows;
        }
    }

    /// Streams `source` one character at a time and returns its shown text.
    fn streamed_text(source: &str) -> String {
        let pieces = source.char_indices();
        assert_streams("", pieces.map(|(at, c)| &source[at..at + c.len_utf8()]));
        let mut document = Document::default();
        document.update(source);
        let shown: Vec<_> = document.segments().map(|(_, _, text)| text).collect();
        shown.join("\n")
    }

    #[test]
    fn streamed_multi_byte_text_survives_shifting_syntax() {
        let source = "Start — **alpha** — *café* — “日本語” and **🚀em—dash** plus \
                      `code—日本語` and **x*y—z*w** end!\n\n```lua\nlocal s = \"日本語—🚀\"\n```";
        let shown = streamed_text(source);
        assert!(shown.contains("**x*y—z*w** end!"), "{shown:?}");
        assert!(shown.contains("local s = \"日本語—🚀\""), "{shown:?}");
    }

    #[test]
    fn streamed_code_keeps_backslashes_before_multi_byte_text() {
        let lines = [
            r#"path = "C:\日本語""#,
            r#"echo "C:\日本語" $'\🚀'"#,
            r#"const re = /\日本語/g; const s = "\café""#,
        ];
        let source = format!(
            "```python\n{}\n```\n\n```bash\n{}\n```\n\n```javascript\n{}\n```",
            lines[0], lines[1], lines[2],
        );
        let shown = streamed_text(&source);
        for line in lines {
            assert!(shown.contains(line), "{line:?} in {shown:?}");
        }
        // Escapes skip two bytes, which can end inside a character.
        streamed_text(r"\é `\日` \$$ ![\🚀](a.png) \—$$x$$ \“");
    }

    #[test]
    fn streamed_links_prices_and_inline_code_match_a_fresh_parse() {
        let source: String = (1..=30)
            .map(|part| {
                format!(
                    "The plan costs $5 and $10 a seat, or \\$3 with the discount; the bound \
                     is $O(n \\log n)$ for part {part}, and **the rest** follows from it. A \
                     [link](https://example.com/{part}) and `inline code` too.\n\n"
                )
            })
            .collect();
        // The text is ASCII, so every chunk is valid on its own.
        let chunks = source.as_bytes().chunks(24);
        assert_streams("", chunks.filter_map(|c| std::str::from_utf8(c).ok()));
        let mut document = Document::default();
        document.update(&source);
        assert_eq!(document.blocks.len(), 30);
        assert!(
            document
                .segments()
                .any(|(_, _, text)| text.contains("for part 30,"))
        );
    }

    #[test]
    fn arbitrary_streams_match_reading_the_whole_reply() {
        const PIECES: &[&str] = &[
            "a", "x y", "{\"k\":", "é表", "İ", " ", "\t", "\n", "\n", "\n\n", "\r", "\r\n", "|",
            "-", "*", "_", "+", "#", "`", "```", "~~~", "chart", "1", ".", ")", ":", "\\", "|---|",
            "- ", "## ", "$", "$$", "mermaid", "![", "](", "![a](b)", "—", "🚀", "“", "\u{3000}",
        ];
        // A fixed xorshift sequence, so that a failure can be repeated.
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = move |bound: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % bound as u64) as usize
        };
        for _ in 0..4000 {
            let pieces: Vec<_> = (0..40).map(|_| PIECES[next(PIECES.len())]).collect();
            assert_streams("", pieces);
        }
    }

    #[test]
    fn streams_past_the_block_limit_match() {
        let start = "- entry\n".repeat(MAX_BLOCKS - 1);
        let pieces = [
            "a", "b|", "\n", "---", "|", "\r", "\n", "tail", "\n", "```", "\nz",
        ];
        assert_streams(&start, pieces);
    }

    #[test]
    fn lines_which_may_still_change_are_parsed_again() {
        for line in [
            "", " ", "-", "- a", "**", "* *", "#", "## a", "``", "```", "~~~x", "12", "1. a",
            "|--", ":-",
        ] {
            assert!(!settled(line), "{line:?}");
        }
        for line in [
            "{\"a\":", "[1,", "Hello", "**Bold", "`code`", "#tag", "-1", "2026 was", "1.5", "é",
        ] {
            assert!(settled(line), "{line:?}");
        }
    }

    #[test]
    fn a_long_unfinished_line_is_extended_without_parsing() {
        let mut document = Document::default();
        for start in ["{\"text\": \"", "intro\n\n```json\n{\"text\": \""] {
            document.update(start);
            assert!(document.extends_last_block("Grüße 表"), "{start:?}");
            assert!(!document.extends_last_block("\n"));
        }
        assert_streams("{\"text\": \"", ["Grüße ", "表", "\"}", "\n", "after"]);
        assert_streams("~~~chart\n{\"x\":", ["[1", "]}", "\n~", "~~", "\nafter"]);
    }

    #[test]
    fn unchanged_tables_are_not_copied_while_later_text_streams() {
        let mut document = Document::default();
        let mut source = "a|b\n-|-\n1|2\n\ntail".to_owned();
        document.update(&source);
        let table = Rc::clone(&document.rows()[0].1);
        for piece in [" more", "\n", "next", "\n\nlast"] {
            source.push_str(piece);
            document.update(&source);
            assert!(Rc::ptr_eq(&table, &document.rows()[0].1), "{source:?}");
        }
        document.update("a|b\n-|-\n1|3");
        assert!(!Rc::ptr_eq(&table, &document.rows()[0].1));
    }

    /// `cargo test --release streaming_a_huge_line -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark"]
    fn streaming_a_huge_line() {
        for (name, start) in [
            ("plain", "{\"text\":\""),
            ("fenced", "```json\n{\"text\":\""),
        ] {
            let mut source = start.to_owned();
            let mut document = Document::default();
            let mut held = Vec::new();
            let began = std::time::Instant::now();
            for _ in 0..8192 {
                source.push_str("sixty-four bytes of an assistant reply, without a line break.. ");
                document.update(&source);
                held = document.rows();
            }
            let elapsed = began.elapsed();
            println!("{name}: {} bytes in {elapsed:?}", source.len());
            assert_eq!(held.len(), 1);
        }
    }

    #[test]
    fn a_math_delimiter_split_across_updates_only_affects_its_line() {
        let mut doc = Document::default();
        for (input, expected) in [
            ("text $", false),
            ("text $$", true),
            ("text $$x$$ tail", true),
            ("text $$x$$ tail\nplain", false),
            ("text $$x$$ tail\nplain\n$$a$$", true),
            ("replacement", false),
            ("$$new$$", true),
            ("", false),
        ] {
            doc.update(input);
            assert_eq!(doc.line_has_math, expected, "{input:?}");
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
