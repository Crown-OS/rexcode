use std::fmt::Write;

/// Escapes characters that could restyle, reorder or hide terminal text.
///
/// Escapes use the JSON `\uXXXX` form, so compact JSON stays valid and keeps
/// its meaning.
pub fn printable(text: &str) -> String {
    let mut safe = String::with_capacity(text.len());
    for character in text.chars() {
        let hidden = character.is_control()
            || matches!(
                character,
                '\u{ad}'
                    | '\u{61c}'
                    | '\u{200b}'..='\u{200f}'
                    | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{2069}'
                    | '\u{feff}'
            );
        if hidden {
            // Every matched character is in the basic multilingual plane.
            // Writing to a String cannot fail.
            let _ = write!(safe, "\\u{:04x}", u32::from(character));
        } else {
            safe.push(character);
        }
    }
    safe
}

#[cfg(test)]
mod tests {
    use super::printable;

    #[test]
    fn escapes_terminal_and_bidirectional_controls() {
        assert_eq!(
            printable("a\u{1b}[2J\u{9b}\u{202e}é\n"),
            "a\\u001b[2J\\u009b\\u202eé\\u000a"
        );
    }
}
