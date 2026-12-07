use crate::ast::Pos;

/// A compile-time or runtime diagnostic with an optional source position and source name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub message: String,
    pub pos: Option<Pos>,
    pub source: Option<String>,
}

impl Diagnostic {
    pub(crate) fn new(message: impl Into<String>, pos: Pos) -> Diagnostic {
        Diagnostic {
            message: message.into(),
            pos: Some(pos),
            source: None,
        }
    }

    pub(crate) fn unplaced(message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            message: message.into(),
            pos: None,
            source: None,
        }
    }

    /// Returns a copy of this diagnostic attributed to `source`.
    pub fn with_source(mut self, source: impl Into<String>) -> Diagnostic {
        self.source = Some(source.into());
        self
    }

    #[cfg(any(feature = "modules", feature = "include"))]
    pub(crate) fn with_source_if_none(mut self, source: &str) -> Diagnostic {
        if self.source.is_none() {
            self.source = Some(source.to_string());
        }
        self
    }

    /// Formats the diagnostic with the function name, 1-based line and column,
    /// offending source line, and ASCII caret pointer.
    pub fn render(&self, name: &str, source: &str) -> String {
        let Some(pos) = self.pos else {
            return format!("fn {name}: {}", self.message);
        };
        let head = format!(
            "fn {name}, line {}, col {}: {}",
            pos.line, pos.col, self.message
        );
        let Some(line) = source.lines().nth((pos.line as usize).saturating_sub(1)) else {
            return head;
        };
        let pad = " ".repeat((pos.col as usize).saturating_sub(1));
        format!("{head}\n  {line}\n  {pad}^")
    }

    /// Returns a copy of this diagnostic with `self.pos` translated into a host
    /// coordinate frame starting at 1-based `(base_line, base_col)`.
    pub fn with_base_pos(mut self, base_line: u32, base_col: u32) -> Diagnostic {
        self.pos = self.pos.map(|p| p.offset_by(base_line, base_col));
        self
    }

    /// Formats the diagnostic with a custom `header` (such as `"+#fn tier"`),
    /// 1-based line and column translated by `(base_line, base_col)`, and the
    /// offending source line and ASCII caret pointer sliced from `source` at
    /// the body-local `self.pos`.
    pub fn render_with_base(
        &self,
        header: &str,
        source: &str,
        base_line: u32,
        base_col: u32,
    ) -> String {
        let Some(pos) = self.pos else {
            return format!("{header}: {}", self.message);
        };
        let host_pos = pos.offset_by(base_line, base_col);
        let head = format!(
            "{header}, line {}, col {}: {}",
            host_pos.line, host_pos.col, self.message
        );
        let Some(line) = source.lines().nth((pos.line as usize).saturating_sub(1)) else {
            return head;
        };
        let pad = " ".repeat((pos.col as usize).saturating_sub(1));
        format!("{head}\n  {line}\n  {pad}^")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        declare, declare_with, free_symbols, parse_form, scan_balanced_form, Dialect, SourceLimits,
    };

    #[test]
    fn diag_source_defaults_to_none_and_with_source_sets_it() {
        let placed = Diagnostic::new("bad", Pos { line: 2, col: 4 });
        assert_eq!(placed.source, None);
        let tagged = placed.with_source("helper.klisp");
        assert_eq!(tagged.source.as_deref(), Some("helper.klisp"));
        assert_eq!(tagged.pos, Some(Pos { line: 2, col: 4 }));

        let unplaced = Diagnostic::unplaced("empty");
        assert_eq!(unplaced.source, None);
        assert_eq!(unplaced.with_source("mod").source.as_deref(), Some("mod"));
    }

    #[test]
    fn diag_source_single_source_apis_keep_none() {
        let d_decl = declare("f", "(fn [x] (+ x \"a\"))").unwrap_err();
        assert_eq!(d_decl.source, None);

        let d_decl_with = declare_with(&Dialect::new(), "f", "(fn [x] (+ x \"a\"))").unwrap_err();
        assert_eq!(d_decl_with.source, None);

        let d_free = free_symbols(&Dialect::new(), "(fn [x]").unwrap_err();
        assert_eq!(d_free.source, None);

        let d_parse = parse_form("(fn [x]", SourceLimits::default()).unwrap_err();
        assert_eq!(d_parse.source, None);

        let d_scan = scan_balanced_form("(fn [x]", SourceLimits::default()).unwrap_err();
        assert_eq!(d_scan.source, None);
    }
}
