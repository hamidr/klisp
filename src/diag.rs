use crate::ast::Pos;

/// A compile-time or runtime diagnostic with an optional source position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub message: String,
    pub pos: Option<Pos>,
}

impl Diagnostic {
    pub(crate) fn new(message: impl Into<String>, pos: Pos) -> Diagnostic {
        Diagnostic {
            message: message.into(),
            pos: Some(pos),
        }
    }

    pub(crate) fn unplaced(message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            message: message.into(),
            pos: None,
        }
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
