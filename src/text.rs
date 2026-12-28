//! Preparation of recognized text for insertion.

/// Trims the recognized text and, when enabled, adds exactly one trailing
/// space so consecutive dictations do not run into each other.
pub fn for_insertion(text: &str, trailing_space: bool) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(trimmed.len() + 1);
    out.push_str(trimmed);
    if trailing_space {
        out.push(' ');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_single_trailing_space() {
        assert_eq!(for_insertion("Привет", true), "Привет ");
        assert_eq!(for_insertion("Привет.", true), "Привет. ");
        assert_eq!(for_insertion("Привет, мир!", true), "Привет, мир! ");
        assert_eq!(for_insertion("  Привет?  ", true), "Привет? ");
        assert_eq!(for_insertion("Он сказал: «Да»", true), "Он сказал: «Да» ");
        assert_eq!(for_insertion("раз  два", true), "раз  два ");
        assert_eq!(for_insertion("", true), "");
        assert_eq!(for_insertion("  \n\t ", true), "");
    }

    #[test]
    fn can_disable_trailing_space() {
        assert_eq!(for_insertion("Привет.", false), "Привет.");
        assert_eq!(for_insertion("  Привет  ", false), "Привет");
        assert_eq!(for_insertion("   ", false), "");
    }
}
