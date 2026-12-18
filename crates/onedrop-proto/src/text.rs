//! Cleaning of short strings a peer chooses, such as its device name.

/// Longest device name shown, in characters.
pub const MAX_NAME_CHARS: usize = 64;

/// Longest app version kept, in characters.
pub const MAX_VERSION_CHARS: usize = 32;

/// True for characters that change how text around them is shown without
/// showing anything themselves: bidi overrides and marks, zero-width spaces,
/// blank fillers, tag characters, variation selectors, line separators, the
/// byte order mark and similar. A name like `Invoice\u{202E}fdp.exe` would
/// otherwise be shown as `Invoiceexe.pdf`.
///
/// The zero-width joiner and non-joiner stay allowed: Urdu, Persian and
/// emoji sequences need them.
pub fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'
            | '\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{E0000}'..='\u{E007F}'
            | '\u{E0100}'..='\u{E01EF}'
    )
}

/// A one-line label: control and invisible format characters removed, runs
/// of whitespace folded to one space, trimmed, and cut to `max_chars`.
pub fn clean_label(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars * 4));
    let mut count = 0;
    let mut pending_space = false;
    for c in raw.chars() {
        if count >= max_chars {
            break;
        }
        if c.is_whitespace() || c.is_control() {
            pending_space = !out.is_empty();
            continue;
        }
        if is_invisible_format(c) {
            continue;
        }
        if pending_space {
            if count + 1 >= max_chars {
                break;
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        out.push(c);
        count += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_ordinary_names() {
        assert_eq!(clean_label("Blue Fox", 64), "Blue Fox");
        assert_eq!(clean_label("حریرہ کا فون", 64), "حریرہ کا فون");
        assert_eq!(
            clean_label("👨\u{200D}👩\u{200D}👧 iPad", 64),
            "👨\u{200D}👩\u{200D}👧 iPad"
        );
    }

    #[test]
    fn removes_tricks() {
        assert_eq!(clean_label("Invoice\u{202E}fdp.exe", 64), "Invoicefdp.exe");
        assert_eq!(clean_label("  a\n\tb\u{0}  ", 64), "a b");
        assert_eq!(clean_label("\u{200B}\u{FEFF}", 64), "");
        assert_eq!(clean_label("a\u{3164}\u{115F}b\u{E0041}\u{034F}", 64), "ab");
        assert_eq!(clean_label("a\u{2028}b", 64), "a b");
    }

    #[test]
    fn cuts_to_length() {
        assert_eq!(clean_label(&"x".repeat(10_000), 64).chars().count(), 64);
        assert_eq!(clean_label("abc def", 4), "abc");
        assert_eq!(clean_label("ééééé", 3), "ééé");
    }
}
