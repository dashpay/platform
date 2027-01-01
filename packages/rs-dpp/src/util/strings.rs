use std::borrow::Cow;

/// `text` in at most `max_bytes` bytes. What is over is left out of the middle and its size
/// named there, because a message that quotes a value says what is wrong with it after the quote.
///
/// A `max_bytes` shorter than that note gives the note alone.
pub fn shorten_middle(text: &str, max_bytes: usize) -> Cow<'_, str> {
    if text.len() <= max_bytes {
        return Cow::Borrowed(text);
    }
    let note = |left_out: usize| format!(" ...[{left_out} bytes left out]... ");
    // The note is never longer than with the largest count it can name
    let kept = max_bytes.saturating_sub(note(text.len()).len());
    let head = &text[..text.floor_char_boundary(kept / 2)];
    let tail = &text[text.ceil_char_boundary(text.len() - kept / 2)..];
    let left_out = text.len() - head.len() - tail.len();
    Cow::Owned(format!("{head}{}{tail}", note(left_out)))
}

pub fn convert_to_homograph_safe_chars(input: &str) -> String {
    let mut replaced = String::with_capacity(input.len());

    for c in input.to_lowercase().chars() {
        match c {
            'o' => replaced.push('0'),
            'l' | 'i' => replaced.push('1'),
            _ => replaced.push(c),
        }
    }

    replaced
}

#[cfg(test)]
mod tests {

    use super::*;

    mod shorten_middle {
        use super::*;

        #[test]
        fn should_keep_a_text_that_fits() {
            assert!(matches!(shorten_middle("12345", 5), Cow::Borrowed("12345")));
        }

        #[test]
        fn should_keep_both_ends_within_the_limit() {
            let text = format!("start{}end", "x".repeat(1_000));

            let shortened = shorten_middle(&text, 100);

            assert!(shortened.len() <= 100);
            assert!(shortened.starts_with("startx") && shortened.ends_with("xend"));
            let kept = shortened.matches('x').count();
            assert!(shortened.contains(&format!("[{} bytes left out]", 1_000 - kept)));
        }

        #[test]
        fn should_not_cut_a_character() {
            let text = "\u{1F980}".repeat(100);
            for max_bytes in 0..text.len() {
                let shortened = shorten_middle(&text, max_bytes);
                assert!(shortened.len() <= max_bytes.max(40), "{max_bytes}");
            }
        }
    }

    mod convert_to_homograph_safe_chars {
        use super::*;

        #[test]
        fn should_convert_0_and_l_to_o_and_l() {
            let result = convert_to_homograph_safe_chars("A0boic0Dlelfl");

            assert_eq!(result, "a0b01c0d1e1f1");
        }
    }
}
