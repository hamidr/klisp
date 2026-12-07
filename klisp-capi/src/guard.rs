use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::{KLISP_STATUS_PANIC, klisp_status};

pub(crate) fn value_guard<T>(on_panic: T, body: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or(on_panic)
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "status-returning entry points arrive with ADR-031 T3"
    )
)]
pub(crate) fn status_guard(body: impl FnOnce() -> klisp_status) -> klisp_status {
    value_guard(KLISP_STATUS_PANIC, body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::KLISP_STATUS_OK;

    #[test]
    fn status_guard_maps_a_panic_to_the_panic_status() {
        let status = status_guard(|| -> klisp_status { panic!("forced panic") });
        assert_eq!(status, KLISP_STATUS_PANIC);
    }

    #[test]
    fn status_guard_passes_a_returned_status_through() {
        assert_eq!(status_guard(|| KLISP_STATUS_OK), KLISP_STATUS_OK);
    }

    #[test]
    fn value_guard_returns_the_fallback_on_panic() {
        assert_eq!(value_guard(7_u32, || panic!("forced panic")), 7);
    }

    #[test]
    fn value_guard_returns_the_value_without_panic() {
        assert_eq!(value_guard(7_u32, || 3), 3);
    }
}
