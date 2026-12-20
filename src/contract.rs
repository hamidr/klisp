use crate::signature::{BoundaryType, Effects};
use std::collections::{BTreeMap, BTreeSet};

/// Arity constraint enforced on a declared function by a [`SignatureContract`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArityConstraint {
    /// Require exactly this many parameters.
    Exact(usize),
    /// Require at least this many parameters.
    AtLeast(usize),
}

/// Constraint enforced on a single parameter of a declared function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParamConstraint {
    /// Unify the parameter with an exact [`BoundaryType`].
    ///
    /// [`BoundaryType::OpenRecord`] unifies as an open structural record row
    /// (`{:field T, ...}`), so the body may read additional fields while base
    /// fields remain in the final [`crate::Signature`].
    Exact(BoundaryType),
    /// Require the parameter to be a stream pipeline `(pipe T)` for any element type `T`.
    AnyPipe,
    /// Require the parameter to be a scalar type (`int`, `float`, `bool`, or `text`).
    Scalar,
}

/// Constraint enforced on the return type of a declared function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReturnConstraint {
    /// Unify the return type with an exact [`BoundaryType`] (including [`BoundaryType::Option`]).
    Exact(BoundaryType),
    /// Require the return type to unify with the given non-optional [`BoundaryType`].
    NonOptional(BoundaryType),
    /// Require the return type to be a `(pipe R)` whose element is a record containing
    /// at least the specified fields.
    PipeRecord(BTreeMap<String, BoundaryType>),
    /// Require the return type to be a scalar type (`int`, `float`, `bool`, or `text`).
    Scalar,
    /// Require the return type to be a scalar (`int`, `float`, `bool`, `text`)
    /// or an optional scalar (`(option int)`, `(option float)`, `(option bool)`,
    /// or `(option text)`).
    OptionalScalar,
}

/// Policy for the `io` effect on a declared function.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum IoPolicy {
    /// Reject functions that perform `io`.
    Forbid,
    /// Allow functions with or without `io`.
    #[default]
    Allow,
    /// Require functions to perform `io`.
    Require,
    /// Allow pure functions and IO functions whose capabilities are a subset of the
    /// listed capability names (rejecting untagged IO and any unlisted capability).
    AllowedCapabilities(BTreeSet<String>),
}

impl IoPolicy {
    /// Creates an [`IoPolicy::AllowedCapabilities`] policy from an iterator of capability names.
    pub fn allowed_capabilities(caps: impl IntoIterator<Item = impl Into<String>>) -> Self {
        IoPolicy::AllowedCapabilities(caps.into_iter().map(Into::into).collect())
    }

    /// Returns whether `effects` satisfies this IO policy.
    pub fn allows_effects(&self, effects: &Effects) -> bool {
        match self {
            IoPolicy::Allow => true,
            IoPolicy::Forbid => !effects.has_io(),
            IoPolicy::Require => effects.has_io(),
            IoPolicy::AllowedCapabilities(allowed) => {
                !effects.io_untagged
                    && !(effects.io && effects.io_caps.is_empty())
                    && effects.io_caps.is_subset(allowed)
            }
        }
    }
}

/// Policy for unhandled `fail` effects on a declared function.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FailPolicy {
    /// Reject functions with any unhandled `fail` effect.
    Forbid,
    /// Allow any unhandled `fail` effects.
    #[default]
    Allow,
    /// Allow only unhandled `fail` effects whose payload matches one of the listed types.
    Allowed(Vec<BoundaryType>),
}

/// Policy for `(pipe T)` usage in a declared function's signature.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PipePolicy {
    /// Reject functions whose parameters or return type contain `(pipe T)`.
    Forbid,
    /// Allow `(pipe T)` in parameters and return types.
    #[default]
    Allow,
}

/// Effect and stream policy attached to a [`SignatureContract`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EffectPolicy {
    /// Policy for the `io` effect.
    pub io: IoPolicy,
    /// Policy for unhandled `fail` effects.
    pub fails: FailPolicy,
    /// Policy for `(pipe T)` in signatures.
    pub pipes: PipePolicy,
}

impl EffectPolicy {
    /// Creates an effect policy allowing `io`, unhandled `fail`, and `pipe`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a pure effect policy forbidding `io`, unhandled `fail`, and `pipe`.
    pub fn pure() -> Self {
        Self {
            io: IoPolicy::Forbid,
            fails: FailPolicy::Forbid,
            pipes: PipePolicy::Forbid,
        }
    }

    /// Sets the `io` effect policy.
    pub fn with_io(mut self, io: IoPolicy) -> Self {
        self.io = io;
        self
    }

    /// Sets the unhandled `fail` effect policy.
    pub fn with_fails(mut self, fails: FailPolicy) -> Self {
        self.fails = fails;
        self
    }

    /// Sets the `(pipe T)` signature policy.
    pub fn with_pipes(mut self, pipes: PipePolicy) -> Self {
        self.pipes = pipes;
        self
    }
}

/// Host-supplied signature and effect contract enforced at declare time.
///
/// Attach a contract to a [`crate::Dialect`] with [`crate::Dialect::with_contract`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SignatureContract {
    arity: Option<ArityConstraint>,
    params: BTreeMap<usize, ParamConstraint>,
    all_params: Option<ParamConstraint>,
    ret: Option<ReturnConstraint>,
    effects: EffectPolicy,
}

impl SignatureContract {
    /// Creates an unconstrained contract.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the parameter arity constraint.
    pub fn with_arity(mut self, arity: ArityConstraint) -> Self {
        self.arity = Some(arity);
        self
    }

    /// Sets a constraint on parameter `index` (zero-based), overriding any
    /// [`SignatureContract::with_all_params`] default at that position.
    pub fn with_param(mut self, index: usize, constraint: ParamConstraint) -> Self {
        self.params.insert(index, constraint);
        self
    }

    /// Sets a default constraint applied to every parameter without a per-index constraint.
    pub fn with_all_params(mut self, constraint: ParamConstraint) -> Self {
        self.all_params = Some(constraint);
        self
    }

    /// Sets the return type constraint.
    pub fn with_return(mut self, ret: ReturnConstraint) -> Self {
        self.ret = Some(ret);
        self
    }

    /// Sets the effect and stream policy.
    pub fn with_effects(mut self, effects: EffectPolicy) -> Self {
        self.effects = effects;
        self
    }

    /// Returns the arity constraint, if any.
    pub fn arity(&self) -> Option<ArityConstraint> {
        self.arity
    }

    /// Returns the per-index parameter constraints.
    pub fn params(&self) -> &BTreeMap<usize, ParamConstraint> {
        &self.params
    }

    /// Returns the per-index constraint for parameter `index`, if any.
    pub fn param(&self, index: usize) -> Option<&ParamConstraint> {
        self.params.get(&index)
    }

    /// Returns the default constraint for all parameters, if any.
    pub fn all_params(&self) -> Option<&ParamConstraint> {
        self.all_params.as_ref()
    }

    /// Returns the return type constraint, if any.
    pub fn ret(&self) -> Option<&ReturnConstraint> {
        self.ret.as_ref()
    }

    /// Returns the effect and stream policy.
    pub fn effects(&self) -> &EffectPolicy {
        &self.effects
    }
}
