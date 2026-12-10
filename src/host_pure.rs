use crate::budget::{Budget, BudgetExceeded};
use crate::value::Value;
use std::fmt;

/// Error returned by [`HostCallContext::charge_fuel`] when the VM fuel budget
/// is exhausted during a pure host function call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostFuelExhausted;

impl fmt::Display for HostFuelExhausted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("host pure function exhausted fuel budget")
    }
}

impl std::error::Error for HostFuelExhausted {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HostPureErrorKind {
    Body,
    Fuel,
    Memory,
}

/// Runtime error returned by a [`HostPureFn`] implementation.
///
/// Maps to [`crate::CallError::Body`] during evaluation (not catchable by
/// `recover`). Hosts that want recoverable error outcomes should return an
/// `Option` or a `defdata` tagged union instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostPureError {
    message: String,
    kind: HostPureErrorKind,
}

impl HostPureError {
    /// Creates a new host pure function error with the given message.
    pub fn new(message: impl Into<String>) -> Self {
        HostPureError {
            message: message.into(),
            kind: HostPureErrorKind::Body,
        }
    }

    /// Returns the error message.
    pub fn message(&self) -> &str {
        &self.message
    }

    pub(crate) fn kind(&self) -> HostPureErrorKind {
        self.kind
    }
}

impl fmt::Display for HostPureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HostPureError {}

impl From<String> for HostPureError {
    fn from(message: String) -> Self {
        HostPureError {
            message,
            kind: HostPureErrorKind::Body,
        }
    }
}

impl From<&str> for HostPureError {
    fn from(message: &str) -> Self {
        HostPureError {
            message: message.to_string(),
            kind: HostPureErrorKind::Body,
        }
    }
}

impl From<HostFuelExhausted> for HostPureError {
    fn from(err: HostFuelExhausted) -> Self {
        HostPureError {
            message: err.to_string(),
            kind: HostPureErrorKind::Fuel,
        }
    }
}

impl From<BudgetExceeded> for HostPureError {
    fn from(_: BudgetExceeded) -> Self {
        HostPureError {
            message: "host pure function exceeded memory budget".to_string(),
            kind: HostPureErrorKind::Memory,
        }
    }
}

/// Execution context passed to a [`HostPureFn`] for fuel, memory budget, and
/// cancellation accounting.
pub struct HostCallContext<'a> {
    fuel_remaining: &'a mut u64,
    fuel_exhausted: bool,
    budget: &'a dyn Budget,
    cancel: &'a dyn Fn() -> bool,
}

impl<'a> HostCallContext<'a> {
    pub(crate) fn new(
        fuel_remaining: &'a mut u64,
        budget: &'a dyn Budget,
        cancel: &'a dyn Fn() -> bool,
    ) -> Self {
        HostCallContext {
            fuel_remaining,
            fuel_exhausted: false,
            budget,
            cancel,
        }
    }

    /// Charges `cost` units against the active evaluation fuel budget.
    pub fn charge_fuel(&mut self, cost: u64) -> Result<(), HostFuelExhausted> {
        if cost > *self.fuel_remaining {
            *self.fuel_remaining = 0;
            self.fuel_exhausted = true;
            return Err(HostFuelExhausted);
        }
        *self.fuel_remaining -= cost;
        Ok(())
    }

    /// Returns the remaining evaluation fuel units.
    pub fn fuel_remaining(&self) -> u64 {
        *self.fuel_remaining
    }

    /// Returns the active heap memory [`Budget`] for this evaluation.
    pub fn budget(&self) -> &dyn Budget {
        self.budget
    }

    /// Polls the active cancellation callback for this evaluation.
    pub fn is_cancelled(&self) -> bool {
        (self.cancel)()
    }

    pub(crate) fn fuel_exhausted(&self) -> bool {
        self.fuel_exhausted
    }
}

impl fmt::Debug for HostCallContext<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostCallContext")
            .field("fuel_remaining", &*self.fuel_remaining)
            .field("fuel_exhausted", &self.fuel_exhausted)
            .finish()
    }
}

/// Pure, deterministic Rust function registered on [`crate::Dialect::pure_fn`].
///
/// Implementations must be pure, deterministic, thread-safe (`Send + Sync`),
/// and must not recurse unboundedly on the caller's thread stack.
pub trait HostPureFn: Send + Sync {
    /// Evaluates the host function synchronously with type-checked arguments.
    fn call(&self, args: &[Value], ctx: &mut HostCallContext<'_>) -> Result<Value, HostPureError>;
}

impl<F> HostPureFn for F
where
    F: Fn(&[Value], &mut HostCallContext<'_>) -> Result<Value, HostPureError> + Send + Sync,
{
    fn call(&self, args: &[Value], ctx: &mut HostCallContext<'_>) -> Result<Value, HostPureError> {
        self(args, ctx)
    }
}
