/// The list marker starting a line.
struct Item<'a> {
    indent: &'a str,
    /// Bytes of the indent, marker and the space after it.
    stop: usize,
    /// The marker of the item that follows.
    next: String,
}

/// `text` split after its leading characters that pass `test`.
fn leading(text: &str, test: impl Fn(char) -> bool) -> (&str, &str) {
    text.split_at(text.find(|c| !test(c)).unwrap_or(text.len()))
}

fn item(line: &str) -> Option<Item<'_>> {
    let (indent, rest) = leading(line, char::is_whitespace);
    let (digits, numbered) = leading(rest, |c| c.is_ascii_digit());
    let mut marks = numbered.chars();
    let mark = marks.next()?;
    let number = match mark {
        '-' | '*' | '+' if digits.is_empty() => None,
        '.' | ')' if !digits.is_empty() => Some(digits.parse::<u64>().ok()?.checked_add(1)?),
        _ => return None,
    };
    let (space, mut content) = leading(marks.as_str(), char::is_whitespace);
    if space.is_empty() {
        return None;
    }
    let mut next = match number {
        Some(number) => format!("{number}{mark}{space}"),
        None => format!("{mark}{space}"),
    };
    let task = ["[ ]", "[x]", "[X]"]
        .iter()
        .find_map(|task| content.strip_prefix(task));
    if let (None, Some(task)) = (number, task) {
        let (gap, rest) = leading(task, char::is_whitespace);
        if !gap.is_empty() {
            content = rest;
            next.push_str("[ ] ");
        }
    }
    Some(Item {
        indent,
        stop: line.len() - content.len(),
        next,
    })
}

/// Whether the end of `text` is inside a fenced code block.
fn fenced(text: &str) -> bool {
    let mut open: Option<(char, usize)> = None;
    for line in text.lines() {
        let line = line.trim_start();
        let Some(mark @ ('`' | '~')) = line.chars().next() else {
            continue;
        };
        let (fence, rest) = leading(line, |c| c == mark);
        match open {
            None if fence.len() >= 3 => open = Some((mark, fence.len())),
            Some((opened, length))
                if opened == mark && fence.len() >= length && rest.trim().is_empty() =>
            {
                open = None;
            }
            _ => {}
        }
    }
    open.is_some()
}

/// What a break at byte `caret` of `text` does in a list item, or `None` for a
/// plain break.
pub(super) fn newline(text: &str, caret: usize) -> Option<(usize, String)> {
    let start = text.get(..caret)?.rfind('\n').map_or(0, |at| at + 1);
    let end = text[caret..].find('\n').map_or(text.len(), |at| caret + at);
    let line = &text[start..end];
    let item = item(line)?;
    if caret < start + item.stop || fenced(&text[..start]) {
        return None;
    }
    let (from, put) = if line[item.stop..].trim().is_empty() {
        // An empty item moves out one level, or leaves the list.
        let kept = item.indent.chars().count().saturating_sub(2);
        (start, item.indent.chars().take(kept).collect())
    } else {
        (caret, format!("\n{}{}", item.indent, item.next))
    };
    Some((from, put))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `|` marks the caret.
    fn broken(marked: &str) -> Option<String> {
        let caret = marked.find('|')?;
        let mut text = marked.replacen('|', "", 1);
        let (from, replacement) = newline(&text, caret)?;
        text.replace_range(from..caret, &replacement);
        text.insert(from + replacement.len(), '|');
        Some(text)
    }

    #[test]
    fn an_item_is_continued_and_an_empty_one_is_left() {
        for (from, to) in [
            ("- one|", "- one\n- |"),
            ("* one| two\nend", "* one\n* | two\nend"),
            ("  + [x] done|", "  + [x] done\n  + [ ] |"),
            ("9. nine|", "9. nine\n10. |"),
            ("  3)  c|", "  3)  c\n  4)  |"),
            ("- é日|", "- é日\n- |"),
            ("a\n- |\nb", "a\n|\nb"),
            ("    1. |", "  |"),
            ("- [ ] |", "|"),
        ] {
            assert_eq!(broken(from).as_deref(), Some(to), "{from:?}");
        }
    }

    #[test]
    fn other_lines_break_plainly() {
        for from in [
            "plain|",
            "-|one",
            "|- one",
            "-one|",
            "1.5|",
            "a. b|",
            "99999999999999999999. a|",
            "```\n- one|",
            "  ```lua\n- one|",
            "~~~\n- one|",
            "````\n```\n- one|",
        ] {
            assert_eq!(broken(from), None, "{from:?}");
        }
    }

    #[test]
    fn a_long_draft_and_a_closed_fence_do_not_stop_the_list() {
        let head = "a line of the draft before it\n".repeat(3000);
        let text = format!("{head}```\nnot a ``` fence\n```\n- two|");
        assert_eq!(broken(&text), Some(text.replace('|', "\n- |")));
    }
}
