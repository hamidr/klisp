/// 1-based line and column position in a klisp source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pos {
    pub line: u32,
    pub col: u32,
}

impl Pos {
    /// Translates a 1-based body-local position into a host coordinate frame
    /// where line 1, column 1 of the klisp source begins at `(base_line, base_col)`.
    pub fn offset_by(self, base_line: u32, base_col: u32) -> Pos {
        let bl = base_line.max(1);
        let bc = base_col.max(1);
        if self.line <= 1 {
            Pos {
                line: bl,
                col: bc.saturating_add(self.col.saturating_sub(1)),
            }
        } else {
            Pos {
                line: bl.saturating_add(self.line - 1),
                col: self.col,
            }
        }
    }
}
