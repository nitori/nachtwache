//! Small helpers for working with parsed HTML and text taken from it.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use scraper::Selector;

/// Returns the parsed form of a CSS selector that is a constant in the code.
/// Each selector is parsed once and kept for the lifetime of the process.
///
/// Panics on an invalid selector, which is a programming error.
pub fn selector(css: &'static str) -> &'static Selector {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, &'static Selector>>> = OnceLock::new();
    let mut cache = CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.entry(css).or_insert_with(|| {
        Box::leak(Box::new(
            Selector::parse(css).expect("selector constants are valid"),
        ))
    })
}

/// Collapses runs of whitespace and cuts the text to at most `max_chars`
/// characters, marking a cut with `…`.
pub fn excerpt(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let mut cut: String = collapsed.chars().take(max_chars).collect();
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpt_collapses_and_cuts() {
        assert_eq!(excerpt("  a \n\t b  ", 10), "a b");
        assert_eq!(excerpt("abcdef", 3), "abc…");
        assert_eq!(excerpt("äöü", 3), "äöü");
    }

    #[test]
    fn selectors_are_cached() {
        assert!(std::ptr::eq(selector("a[href]"), selector("a[href]")));
    }
}
