use crate::ast::Pos;

/// Structured category of a compile-time or host [`Diagnostic`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DiagnosticKind {
    /// Lexical or syntactic error during reading or parsing.
    Syntax,
    /// Error defining or expanding a `defsyntax` macro.
    Macro,
    /// Attempt to define or bind a name reserved by `Dialect::reserve_names`.
    ReservedName,
    /// Type inference, lowering, signature, or bytecode compilation error.
    Type,
    /// Host [`crate::SignatureContract`] violation.
    Contract,
    /// Helper lookup or dependency-cycle error in `declare_with_resolver`.
    Resolver,
    /// Source size, nesting, macro expansion, type-node, helper-count, or compile-memory limit breach.
    Limit,
    /// Host-supplied diagnostic (for example from a specialized command resolver).
    Host,
}

/// A compile-time or runtime diagnostic with an optional source position and source name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub message: String,
    pub pos: Option<Pos>,
    pub source: Option<String>,
    pub kind: DiagnosticKind,
}

impl Diagnostic {
    pub(crate) fn new(message: impl Into<String>, pos: Pos) -> Diagnostic {
        Diagnostic {
            message: message.into(),
            pos: Some(pos),
            source: None,
            kind: DiagnosticKind::Type,
        }
    }

    pub(crate) fn unplaced(message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            message: message.into(),
            pos: None,
            source: None,
            kind: DiagnosticKind::Type,
        }
    }

    /// Returns the structured [`DiagnosticKind`] of this diagnostic.
    pub fn kind(&self) -> DiagnosticKind {
        self.kind
    }

    /// Returns a copy of this diagnostic categorized as `kind`.
    pub fn with_kind(mut self, kind: DiagnosticKind) -> Diagnostic {
        self.kind = kind;
        self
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

    #[test]
    fn given_syntax_error_when_declaring_then_kind_is_syntax() {
        let d = declare("f", "(fn [x]").unwrap_err();
        assert_eq!(d.kind(), DiagnosticKind::Syntax);
        assert_eq!(d.kind, DiagnosticKind::Syntax);
    }

    #[test]
    fn given_macro_error_when_declaring_then_kind_is_macro() {
        let d = Dialect::new()
            .prelude("(defsyntax broken)")
            .precompile_preludes()
            .unwrap_err();
        assert_eq!(d.kind(), DiagnosticKind::Macro);

        let d_forbid = declare_with(
            &Dialect::new().forbid_user_macros(true),
            "f",
            "(defsyntax m ([?x] ?x)) (fn [x] (m x))",
        )
        .unwrap_err();
        assert_eq!(d_forbid.kind(), DiagnosticKind::Macro);
    }

    #[test]
    fn given_reserved_name_when_declaring_then_kind_is_reserved_name() {
        let dialect = Dialect::new().reserve_names(["check"]);
        let d = declare_with(&dialect, "check", "(fn [x] x)").unwrap_err();
        assert_eq!(d.kind(), DiagnosticKind::ReservedName);
    }

    #[test]
    fn given_type_error_when_declaring_then_kind_is_type() {
        let d = declare("f", "(fn [x] (+ x \"a\"))").unwrap_err();
        assert_eq!(d.kind(), DiagnosticKind::Type);
    }

    #[test]
    fn given_contract_violations_when_declaring_then_kind_is_contract() {
        let arity_dialect = Dialect::new().with_contract(
            crate::SignatureContract::new().with_arity(crate::ArityConstraint::Exact(2)),
        );
        let d_arity = declare_with(&arity_dialect, "f", "(fn [x] (+ x 1))").unwrap_err();
        assert_eq!(d_arity.kind(), DiagnosticKind::Contract);

        let ret_dialect = Dialect::new().with_contract(
            crate::SignatureContract::new().with_return(crate::ReturnConstraint::Scalar),
        );
        let d_ret = declare_with(&ret_dialect, "f", "(fn [] '(1 2))").unwrap_err();
        assert_eq!(d_ret.kind(), DiagnosticKind::Contract);

        let io_dialect =
            Dialect::new()
                .with_contract(crate::SignatureContract::new().with_effects(
                    crate::EffectPolicy::default().with_io(crate::IoPolicy::Require),
                ));
        let d_io = declare_with(&io_dialect, "f", "(fn [] 1)").unwrap_err();
        assert_eq!(d_io.kind(), DiagnosticKind::Contract);
    }

    #[test]
    fn given_limit_breaches_when_declaring_then_kind_is_limit() {
        let bytes_dialect = Dialect::new().with_source_limits(SourceLimits {
            max_bytes: 8,
            ..SourceLimits::default()
        });
        let d_bytes = declare_with(&bytes_dialect, "f", "(fn [x] (+ x 1))").unwrap_err();
        assert_eq!(d_bytes.kind(), DiagnosticKind::Limit);

        let nest_dialect = Dialect::new().with_source_limits(SourceLimits {
            max_nesting: 2,
            ..SourceLimits::default()
        });
        let d_nest = declare_with(&nest_dialect, "f", "(fn [x] (+ (+ x 1) 2))").unwrap_err();
        assert_eq!(d_nest.kind(), DiagnosticKind::Limit);

        let exp_dialect = Dialect::new()
            .prelude("(defsyntax dup ([?x] (+ ?x ?x)))")
            .with_expansion_limits(crate::ExpansionLimits {
                max_nodes: 5,
                ..crate::ExpansionLimits::default()
            });
        let d_exp = declare_with(&exp_dialect, "f", "(fn [x] (dup (dup (dup x))))").unwrap_err();
        assert_eq!(d_exp.kind(), DiagnosticKind::Limit);

        let type_dialect = Dialect::new().with_type_limits(crate::TypeLimits { max_nodes: 2 });
        let d_type = declare_with(&type_dialect, "f", "(fn [x] (+ x 1))").unwrap_err();
        assert_eq!(d_type.kind(), DiagnosticKind::Limit);
    }

    #[cfg(feature = "modules")]
    #[test]
    fn given_resolver_errors_when_declaring_then_kind_is_resolver() {
        let dialect = Dialect::new();
        let opts = crate::ResolverOptions::default();
        let d_lookup =
            crate::declare_with_resolver(&dialect, &opts, "main", "(fn [x] (helper x))", |_name| {
                Err("storage unavailable".to_string())
            })
            .unwrap_err();
        assert_eq!(d_lookup.kind(), DiagnosticKind::Resolver);

        let no_cycles = crate::ResolverOptions::new().with_allow_cycles(false);
        let d_cycle = crate::declare_with_resolver(
            &dialect,
            &no_cycles,
            "a",
            "(fn [^int x] (b x))",
            |name| match name {
                "b" => Ok(Some("(fn [^int x] (a x))".to_string())),
                _ => Ok(None),
            },
        )
        .unwrap_err();
        assert_eq!(d_cycle.kind(), DiagnosticKind::Resolver);
    }
}
