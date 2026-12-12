//! UTF-8 text helpers.
//!
//! The M1 oracle used Rust string semantics (`str::lines`, `str::trim`,
//! `str::split_whitespace`), so this crate is the reference and the helpers here
//! are thin, explicit wrappers over `std`.

/// Mirrors `str::lines`: split on LF, remove one CR before each LF, drop a final empty line.
pub fn lines(input: &str) -> Vec<&str> {
    input.lines().collect()
}

/// Unicode White_Space trim, identical to `str::trim`.
pub fn trim(value: &str) -> &str {
    value.trim()
}

/// `str::split_whitespace`.
pub fn split_whitespace(value: &str) -> Vec<&str> {
    value.split_whitespace().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_match_rust_semantics() {
        assert_eq!(lines("a\r\nb\n"), vec!["a", "b"]);
        assert_eq!(lines(""), Vec::<&str>::new());
    }

    #[test]
    fn whitespace_is_unicode_white_space() {
        assert_eq!(trim("\u{00a0} hi \u{3000}"), "hi");
        assert_eq!(split_whitespace("a\u{2003}b  c"), vec!["a", "b", "c"]);
    }
}
