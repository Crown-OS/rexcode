//! Makes process output, such as a provider's error details, safe to show as
//! plain text: no terminal escapes, overwritten progress or control characters.

use std::borrow::Cow;
use std::iter::{Peekable, repeat_n};
use std::str::Chars;

/// Only this much of the end of a longer text is read.
const KEEP_BYTES: usize = 32 * 1024;
/// Only this many of the last lines are shown.
const KEEP_LINES: usize = 400;
const TAB: usize = 8;
const TRIMMED: &str = "… earlier output trimmed\n";

/// `text` as a terminal would have left it, without styling. A long text keeps
/// its end and says that the beginning was trimmed. Borrows when there is
/// nothing to change.
pub fn terminal_text(text: &str) -> Cow<'_, str> {
    if text.len() <= KEEP_BYTES
        && !text.chars().any(|c| c.is_control() && c != '\n')
        && text.trim_end().len() == text.len()
        && text.split('\n').count() <= KEEP_LINES
    {
        return Cow::Borrowed(text);
    }

    let (kept, mut earlier) = tail(text);
    let mut shown = String::with_capacity(kept.len());
    let mut plain = String::new();
    for (index, line) in kept.split('\n').enumerate() {
        if index > 0 {
            shown.push('\n');
        }
        plain.clear();
        strip_escapes(line, &mut plain);
        push_line(&plain, &mut shown);
    }
    shown.truncate(shown.trim_end().len());

    if let Some((start, _)) = shown.rmatch_indices('\n').nth(KEEP_LINES - 1) {
        shown.drain(..=start);
        earlier = true;
    }
    if earlier {
        shown.insert_str(0, TRIMMED);
    }
    Cow::Owned(shown)
}

/// The end of `text`, from a line start where possible, and whether any of the
/// beginning was left out.
fn tail(text: &str) -> (&str, bool) {
    if text.len() <= KEEP_BYTES {
        return (text, false);
    }
    let mut start = text.len() - KEEP_BYTES;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let kept = &text[start..];
    let whole_lines = kept
        .split_once('\n')
        .map(|(_, rest)| rest)
        .filter(|rest| !rest.is_empty());
    (whole_lines.unwrap_or(kept), true)
}

fn strip_escapes(line: &str, plain: &mut String) {
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            skip_escape(&mut chars);
        } else {
            plain.push(c);
        }
    }
}

/// Consumes what follows an escape character. An unfinished sequence does not
/// consume text that cannot belong to it.
fn skip_escape(chars: &mut Peekable<Chars<'_>>) {
    match chars.peek() {
        // Control sequence: parameters, intermediates, one final byte.
        Some('[') => {
            chars.next();
            while chars.next_if(|c| (' '..='?').contains(c)).is_some() {}
            chars.next_if(|c| ('@'..='~').contains(c));
        }
        // Title, link and other strings, ended by BEL or `ESC \`.
        Some(']' | 'P' | 'X' | '^' | '_') => {
            while chars.next_if(|&c| c != '\x07' && c != '\x1b').is_some() {}
            chars.next_if_eq(&'\x07');
        }
        _ => {
            while chars.next_if(|c| (' '..='/').contains(c)).is_some() {}
            chars.next_if(|c| ('0'..='~').contains(c));
        }
    }
}

/// Appends what remains visible of one line: the last thing written after a
/// carriage return, with tabs expanded and other controls dropped.
fn push_line(line: &str, shown: &mut String) {
    let written = line.rsplit('\r').find(|part| !part.is_empty());
    let mut column = 0;
    for c in written.unwrap_or_default().chars() {
        if c == '\t' {
            let pad = TAB - column % TAB;
            shown.extend(repeat_n(' ', pad));
            column += pad;
        } else if !c.is_control() {
            shown.push(c);
            column += 1;
        }
    }
}
