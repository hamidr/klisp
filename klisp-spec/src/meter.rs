use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use klisp::{Budget, BudgetExceeded, CallError, ChainLimits, Limits};

use crate::{DEFAULT_MEMORY_BYTES, DEFAULT_SPEC_FUEL, Limit, MAX_COMMANDS};

#[derive(Default)]
pub(crate) struct MemoryCap {
    live: AtomicUsize,
}

impl Budget for MemoryCap {
    fn charge(&self, bytes: usize) -> Result<(), BudgetExceeded> {
        let mut live = self.live.load(Ordering::Relaxed);
        loop {
            let next = live.saturating_add(bytes);
            if next > DEFAULT_MEMORY_BYTES {
                return Err(BudgetExceeded);
            }
            match self
                .live
                .compare_exchange_weak(live, next, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => return Ok(()),
                Err(current) => live = current,
            }
        }
    }

    fn release(&self, bytes: usize) {
        self.live.fetch_sub(bytes, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Owner {
    Deftest,
    WithFuel(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Exhausted {
    pub(crate) limit: Limit,
    pub(crate) owner: Owner,
}

pub(crate) enum Halt {
    Error(String),
    Exhausted(Exhausted),
}

impl Halt {
    #[cfg(feature = "pipe")]
    pub(crate) fn message(&self) -> String {
        match self {
            Halt::Error(message) => message.clone(),
            Halt::Exhausted(exhausted) => exhausted.limit.to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Grant {
    pub(crate) fuel: u64,
    owner: Owner,
    budget: u64,
}

impl Grant {
    pub(crate) fn exhausted(&self, error: &CallError) -> Option<Exhausted> {
        let (limit, owner) = match error {
            CallError::Fuel => (
                Limit::Fuel {
                    budget: self.budget,
                },
                self.owner,
            ),
            CallError::Memory => (
                Limit::Memory {
                    bytes: DEFAULT_MEMORY_BYTES,
                },
                Owner::Deftest,
            ),
            CallError::Steps => (Limit::Commands { max: MAX_COMMANDS }, Owner::Deftest),
            _ => return None,
        };
        Some(Exhausted { limit, owner })
    }

    pub(crate) fn limits(self, memory: &MemoryCap) -> ChainLimits<'_> {
        ChainLimits::new(Limits::unbounded(self.fuel).with_budget(memory))
            .with_max_steps(MAX_COMMANDS)
    }

    #[cfg(feature = "pipe")]
    pub(crate) fn less(self, spent: u64) -> Grant {
        Grant {
            fuel: self.fuel.saturating_sub(spent),
            ..self
        }
    }
}

struct Frame {
    size: u64,
    spent: u64,
    line: u32,
}

pub(crate) struct Meter {
    spent: u64,
    frames: Vec<Frame>,
    memory: Arc<MemoryCap>,
}

impl Meter {
    pub(crate) fn new() -> Self {
        Meter {
            spent: 0,
            frames: Vec::new(),
            memory: Arc::default(),
        }
    }

    pub(crate) fn grant(&self) -> Grant {
        let mut grant = Grant {
            fuel: DEFAULT_SPEC_FUEL.saturating_sub(self.spent),
            owner: Owner::Deftest,
            budget: DEFAULT_SPEC_FUEL,
        };
        let mut tightest: Option<(usize, u64)> = None;
        for (index, frame) in self.frames.iter().enumerate() {
            let left = frame.size.saturating_sub(frame.spent);
            if tightest.is_none_or(|(_, least)| left <= least) {
                tightest = Some((index, left));
            }
        }
        if let Some((index, left)) = tightest
            && left < grant.fuel
        {
            grant = Grant {
                fuel: left,
                owner: Owner::WithFuel(index),
                budget: self.frames[index].size,
            };
        }
        grant
    }

    pub(crate) fn limits(&self, grant: Grant) -> ChainLimits<'_> {
        grant.limits(&self.memory)
    }

    pub(crate) fn memory(&self) -> Arc<MemoryCap> {
        Arc::clone(&self.memory)
    }

    pub(crate) fn charge(&mut self, fuel: u64) {
        self.charge_deftest(fuel);
        for frame in &mut self.frames {
            frame.spent = frame.spent.saturating_add(fuel);
        }
    }

    pub(crate) fn charge_deftest(&mut self, fuel: u64) {
        self.spent = self.spent.saturating_add(fuel);
    }

    pub(crate) fn open(&mut self, size: u64, line: u32) -> Result<(), String> {
        let enclosing = self
            .frames
            .last()
            .map_or(DEFAULT_SPEC_FUEL, |frame| frame.size);
        if size > enclosing {
            return Err(format!(
                "(with-fuel {size} ...) would not lower the enclosing budget of {enclosing}; give it at most {enclosing}"
            ));
        }
        self.frames.push(Frame {
            size,
            spent: 0,
            line,
        });
        Ok(())
    }

    pub(crate) fn close(&mut self) {
        self.frames.pop();
    }

    pub(crate) fn frame(&self, index: usize) -> Option<(u64, u32)> {
        self.frames.get(index).map(|frame| (frame.size, frame.line))
    }
}
