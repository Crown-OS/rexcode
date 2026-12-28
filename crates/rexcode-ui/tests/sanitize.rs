use std::borrow::Cow;

use rexcode_ui::sanitize::terminal_text;

#[test]
fn plain_text_is_borrowed() {
    let text = "provider failed: quota exceeded\n  try later — ü";
    assert!(matches!(terminal_text(text), Cow::Borrowed(same) if same == text));
}

#[test]
fn escapes_and_controls_are_removed() {
    let text = "\x1b]0;title\x07\x1b[1;31merror:\x1b[0m missing\x1b(B target\x07\x08\n\
                \x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\";
    assert_eq!(terminal_text(text), "error: missing target\nlink");
}

#[test]
fn unfinished_escapes_keep_the_following_lines() {
    assert_eq!(terminal_text("a\x1b[31\nb\x1b]0;title\nc\x1b"), "a\nb\nc");
}

#[test]
fn overwritten_progress_is_removed() {
    let text = "fetch 10%\rfetch 100%\r\ndone\r\x1b[K\n\n";
    assert_eq!(terminal_text(text), "fetch 100%\ndone");
}

#[test]
fn tabs_reach_the_next_stop() {
    assert_eq!(
        terminal_text("é\tb\n12345678\tc"),
        "é       b\n12345678        c"
    );
}

#[test]
fn long_output_keeps_its_last_lines() {
    let text: String = (1..=5000).map(|n| format!("row {n}\n")).collect();
    let shown = terminal_text(&text);
    let mut lines = shown.lines();
    assert_eq!(lines.next(), Some("… earlier output trimmed"));
    assert_eq!(lines.next(), Some("row 4601"));
    assert_eq!(lines.clone().last(), Some("row 5000"));
    assert_eq!(lines.count(), 399);
}

#[test]
fn a_huge_line_is_cut_between_characters() {
    let text = "€".repeat(20_000);
    let shown = terminal_text(&text);
    let kept = shown.strip_prefix("… earlier output trimmed\n");
    assert_eq!(kept, Some("€".repeat(32 * 1024 / 3).as_str()));
}
