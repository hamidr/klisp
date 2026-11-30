use crate::ast::Lambda;
use crate::diag::Diagnostic;
use crate::typer::Inferred;
use crate::types::Type;
use std::fmt;

/// Scalar types permitted at the host function boundary (`int`, `float`, `bool`, `text`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundaryType {
    Int,
    Float,
    Bool,
    Text,
}

impl BoundaryType {
    /// Returns the klisp type name (`"int"`, `"float"`, `"bool"`, or `"text"`).
    pub fn name(self) -> &'static str {
        match self {
            BoundaryType::Int => "int",
            BoundaryType::Float => "float",
            BoundaryType::Bool => "bool",
            BoundaryType::Text => "text",
        }
    }

    fn from_type(t: &Type) -> Option<BoundaryType> {
        match t {
            Type::Int => Some(BoundaryType::Int),
            Type::Float => Some(BoundaryType::Float),
            Type::Bool => Some(BoundaryType::Bool),
            Type::Text => Some(BoundaryType::Text),
            _ => None,
        }
    }
}

/// Inferred boundary parameter and return type signature of a [`crate::CompiledFn`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    pub params: Vec<BoundaryType>,
    pub ret: BoundaryType,
    pub ret_optional: bool,
    #[cfg(feature = "io")]
    pub ret_io: bool,
}

impl Signature {
    /// Formats the parameter list as `(t1, t2, ...)`.
    pub fn params_text(&self) -> String {
        let names: Vec<&str> = self.params.iter().map(|t| t.name()).collect();
        format!("({})", names.join(", "))
    }

    /// Formats the return type (`T`, `T?`, `(io T)`, or `(io T?)`).
    pub fn ret_text(&self) -> String {
        let base = if self.ret_optional {
            format!("{}?", self.ret.name())
        } else {
            self.ret.name().to_string()
        };
        #[cfg(feature = "io")]
        if self.ret_io {
            return format!("(io {base})");
        }
        base
    }
}

impl fmt::Display for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} -> {}", self.params_text(), self.ret_text())
    }
}

const OPEN_HINT: &str = "use it in the body or add a hint such as ^int";

pub(crate) fn from_inferred(inferred: &Inferred, lambda: &Lambda) -> Result<Signature, Diagnostic> {
    let mut params = Vec::with_capacity(inferred.params.len());
    for (ty, param) in inferred.params.iter().zip(&lambda.params) {
        match (BoundaryType::from_type(ty), ty) {
            (Some(k), _) => params.push(k),
            (None, Type::Var(_)) => {
                return Err(Diagnostic::new(
                    format!("parameter `{}` has an open type; {OPEN_HINT}", param.name),
                    param.pos,
                ))
            }
            (None, other) => {
                return Err(Diagnostic::new(
                    format!(
                        "parameter `{}` has type {other}, which is not a boundary type; parameters are int, float, text or bool",
                        param.name
                    ),
                    param.pos,
                ))
            }
        }
    }
    let pos = lambda.body.pos;
    #[cfg(feature = "io")]
    let (ret_ty, ret_io) = match &inferred.ret {
        Type::Io(inner) => {
            if lambda.ret_hint != Some(crate::ast::Hint::Io) {
                return Err(Diagnostic::new(
                    format!(
                        "the result has type {}, which is not a boundary type; add a ^(io _) return hint for IO functions",
                        inferred.ret
                    ),
                    pos,
                ));
            }
            (inner.as_ref(), true)
        }
        other => (other, false),
    };
    #[cfg(not(feature = "io"))]
    let ret_ty = &inferred.ret;
    let (inner, ret_optional) = match ret_ty {
        Type::Option(inner) => (inner.as_ref(), true),
        other => (other, false),
    };
    match (BoundaryType::from_type(inner), inner) {
        (Some(ret), _) => Ok(Signature {
            params,
            ret,
            ret_optional,
            #[cfg(feature = "io")]
            ret_io,
        }),
        (None, Type::Var(_)) => Err(Diagnostic::new(
            format!("the result has an open type; {OPEN_HINT} or return a value"),
            pos,
        )),
        (None, _) => Err(Diagnostic::new(
            format!(
                "the result has type {}, which is not a boundary type; results are int, float, text or bool, or one of them with nil",
                inferred.ret
            ),
            pos,
        )),
    }
}
