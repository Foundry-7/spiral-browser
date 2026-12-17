//! Spiral Browser — CSS Parser (frozen shim).
//!
//! **Frozen (ADR 0010, M2-01).** This crate used to host a
//! hand-rolled CSS parser; CSS parsing lives in
//! `spiral_fmt::css` (Fork 1-B, ADR 0001). Production code has
//! now migrated: `spiral-gyre`'s `src/` imports the CSS types
//! from `spiral_fmt` directly. The crate is frozen — not yet
//! retired — because `crates/spiral-gyre/tests/` still uses
//! the [`CssParser`] adapter and [`Stylesheet`] type, and that
//! directory is outside M2-01's `owns:` paths. It exposes no
//! surface beyond what those tests consume; retire the crate
//! together with migrating those two test files to
//! `spiral_fmt::parse_css`.
//!
//! New code should depend on `spiral_fmt` directly and call
//! [`spiral_fmt::parse_css`].

#![deprecated(
    since = "0.2.0",
    note = "spiral-css is a frozen shim (ADR 0010). Production code \
            uses spiral_fmt::css instead (entry point: \
            spiral_fmt::parse_css)."
)]

#[allow(deprecated)]
pub use spiral_fmt::Stylesheet;

use spiral_core::Error;
use spiral_core::Result;

/// CSS parser adapter kept for the Gyre integration tests
/// (see crate docs).
///
/// Thin adapter over [`spiral_fmt::parse_css`] keeping the old
/// `parse` + `stylesheet()` shape.
#[deprecated(
    since = "0.2.0",
    note = "spiral_css::CssParser is a shim. Use spiral_fmt::parse_css \
            directly."
)]
#[derive(Debug, Clone, Default)]
pub struct CssParser {
    stylesheet: Stylesheet,
}

#[allow(deprecated)]
impl CssParser {
    /// Create a new, empty parser.
    #[must_use]
    pub fn new() -> Self {
        Self {
            stylesheet: Stylesheet::default(),
        }
    }

    /// Parse `css` source text and store the resulting
    /// stylesheet. Any parse error is converted to a
    /// `spiral_core::Error`.
    pub fn parse(&mut self, css: &str) -> Result<()> {
        self.stylesheet = spiral_fmt::parse_css(css)
            .map_err(|e| Error::Parse(format!("css parse error: {e}")))?;
        Ok(())
    }

    /// Borrow the parsed stylesheet. Empty until
    /// [`Self::parse`] has been called at least once.
    #[must_use]
    pub fn stylesheet(&self) -> &Stylesheet {
        &self.stylesheet
    }
}

#[cfg(test)]
#[allow(deprecated)]
mod tests {
    use super::*;

    #[test]
    fn shim_parses_simple_qualified_rule() {
        let mut parser = CssParser::new();
        parser.parse("p { color: red; }").expect("parse");
        let sheet = parser.stylesheet();
        let rules: Vec<_> = sheet.qualified_rules().collect();
        assert_eq!(rules.len(), 1);
        let q = rules[0];
        assert_eq!(q.declarations.len(), 1);
        assert_eq!(q.declarations[0].name, "color");
    }

    #[test]
    fn shim_empty_stylesheet_default() {
        let parser = CssParser::new();
        let sheet = parser.stylesheet();
        assert!(sheet.qualified_rules().next().is_none());
        assert!(sheet.at_rules().next().is_none());
    }
}
