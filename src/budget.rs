/// Error returned by [`Budget::charge`] when a call exceeds its heap memory cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetExceeded;

/// Heap memory accounting hook for a klisp evaluation.
pub trait Budget {
    fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded>;
    fn release(&self, bytes: usize);
    #[doc(hidden)]
    fn is_unlimited(&self) -> bool {
        false
    }
}

/// No-op [`Budget`] implementation that imposes no memory limit.
#[derive(Clone, Copy, Debug, Default)]
pub struct Unlimited;

impl Budget for Unlimited {
    fn charge(&self, _bytes: usize) -> Result<(), BudgetExceeded> {
        Ok(())
    }

    fn release(&self, _bytes: usize) {}

    fn is_unlimited(&self) -> bool {
        true
    }
}

fn never_cancelled() -> bool {
    false
}

static NEVER_CANCELLED_FN: fn() -> bool = never_cancelled;

#[inline]
pub(crate) fn is_never_cancelled(cancel: &dyn Fn() -> bool) -> bool {
    std::ptr::eq(
        (cancel as *const dyn Fn() -> bool).cast::<()>(),
        (&raw const NEVER_CANCELLED_FN).cast::<()>(),
    )
}

/// Number of evaluation steps between polls of the [`Limits::cancel`] callback.
pub const CANCEL_POLL_STEPS: u64 = 10_000;
/// Default fuel limit per call (`1_000_000` steps).
pub const DEFAULT_FUEL: u64 = 1_000_000;
/// Default cap on non-tail evaluation stack depth.
pub const DEFAULT_MAX_DEPTH: usize = 250;
/// Default cap on expanded pipe operators counted by `PipeVal::expanded_operators`.
pub const DEFAULT_MAX_PIPE_OPERATORS: usize = 16_384;

/// Fuel, recursion depth, pipe operator, cancellation, and memory limits for [`crate::CompiledFn::call`].
#[derive(Clone, Copy)]
pub struct Limits<'a> {
    pub fuel: u64,
    pub max_depth: usize,
    pub max_pipe_operators: usize,
    pub cancel: &'a dyn Fn() -> bool,
    pub budget: &'a dyn Budget,
}

impl Limits<'static> {
    /// Creates limits with the given `fuel`, [`DEFAULT_MAX_DEPTH`], [`DEFAULT_MAX_PIPE_OPERATORS`], no cancellation, and [`Unlimited`] memory budget.
    pub fn unbounded(fuel: u64) -> Limits<'static> {
        Limits {
            fuel,
            max_depth: DEFAULT_MAX_DEPTH,
            max_pipe_operators: DEFAULT_MAX_PIPE_OPERATORS,
            cancel: &NEVER_CANCELLED_FN,
            budget: &Unlimited,
        }
    }
}

impl<'a> Limits<'a> {
    /// Sets the maximum non-tail recursion stack depth for the call.
    pub fn with_max_depth(mut self, max_depth: usize) -> Self {
        self.max_depth = max_depth;
        self
    }

    /// Sets the maximum expanded operator count for pipes built during the call.
    pub fn with_max_pipe_operators(mut self, max_pipe_operators: usize) -> Self {
        self.max_pipe_operators = max_pipe_operators;
        self
    }

    /// Sets the cancellation callback polled every [`CANCEL_POLL_STEPS`] steps.
    pub fn with_cancel(mut self, cancel: &'a dyn Fn() -> bool) -> Self {
        self.cancel = cancel;
        self
    }

    /// Sets the heap memory budget for the call.
    pub fn with_budget(mut self, budget: &'a dyn Budget) -> Self {
        self.budget = budget;
        self
    }
}

pub(crate) struct CompileBudgetGuard<'a> {
    budget: Option<&'a dyn Budget>,
    charged: usize,
}

impl<'a> CompileBudgetGuard<'a> {
    #[inline]
    pub(crate) fn new(budget: Option<&'a dyn Budget>) -> Self {
        Self { budget, charged: 0 }
    }

    #[inline]
    pub(crate) fn is_active(&self) -> bool {
        self.budget.is_some()
    }

    #[inline]
    pub(crate) fn charge_delta(
        &mut self,
        tracked: &mut usize,
        current_bytes: usize,
    ) -> Result<(), BudgetExceeded> {
        let Some(budget) = self.budget else {
            return Ok(());
        };
        if current_bytes > *tracked {
            let delta = current_bytes - *tracked;
            self.charge_raw(budget, delta)?;
            *tracked = current_bytes;
        }
        Ok(())
    }

    #[inline(never)]
    fn charge_raw(&mut self, budget: &dyn Budget, delta: usize) -> Result<(), BudgetExceeded> {
        budget.charge(delta)?;
        self.charged = self.charged.saturating_add(delta);
        Ok(())
    }
}

impl Drop for CompileBudgetGuard<'_> {
    fn drop(&mut self) {
        if let Some(budget) = self.budget {
            if self.charged > 0 {
                let bytes = self.charged;
                self.charged = 0;
                budget.release(bytes);
            }
        }
    }
}
