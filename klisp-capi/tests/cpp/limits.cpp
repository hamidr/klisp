#include "check.hpp"

#include <cstddef>
#include <cstdint>
#include <stdexcept>
#include <utility>

using klisp::CallError;
using klisp::CompiledFn;
using klisp::Limits;
using klisp::Value;

static CompiledFn spin() { return OK(klisp::declare("spin", "(fn ^int [^int n] (spin n))")); }

static CompiledFn grow() {
  return OK(klisp::declare("grow", "(fn [^text s ^int n] (if (= n 0) s (grow (str s s) (- n 1))))"));
}

static CompiledFn deep() {
  return OK(klisp::declare("deep", "(fn ^int [^int n] (if (= n 0) 0 (+ 1 (deep (- n 1)))))"));
}

static std::vector<Value> grow_args() { return {OK(Value::text("Ada")), OK(Value::integer(40))}; }

static void given_little_fuel_when_a_loop_runs_then_it_stops_with_a_fuel_error() {
  Limits limits = OK(Limits::create());
  OK(limits.set_fuel(500));
  klisp::CallOutcome outcome = spin().call({OK(Value::integer(1))}, limits);
  CHECK(!outcome.result);
  CHECK(outcome.result.error().call_error() == CallError::Fuel);
  CHECK(outcome.fuel_used >= 500);
}

static void given_a_shallow_depth_limit_when_recursion_goes_deeper_then_the_body_fails() {
  Limits limits = OK(Limits::create());
  OK(limits.set_max_depth(8));
  klisp::CallOutcome outcome = deep().call({OK(Value::integer(50))}, limits);
  CHECK(!outcome.result);
  CHECK(outcome.result.error().call_error() == CallError::Body);
  CHECK(outcome.result.error().message().find("recursion too deep") != std::string_view::npos);
  CHECK(OK(OK(deep().call({OK(Value::integer(5))}, limits).result).as_int()) == 5);
}

static void given_a_memory_cap_when_a_call_grows_past_it_then_it_fails_with_memory() {
  Limits limits = OK(Limits::create());
  OK(limits.set_memory_cap(4096));
  klisp::CallOutcome outcome = grow().call(grow_args(), limits);
  CHECK(outcome.result.error().call_error() == CallError::Memory);
}

static void given_a_cancel_callback_when_it_returns_true_then_the_call_is_cancelled() {
  int polls = 0;
  Limits limits = OK(Limits::create());
  OK(limits.set_fuel(KLISP_DEFAULT_FUEL * 10));
  OK(limits.set_cancel([&polls] {
    ++polls;
    return true;
  }));
  klisp::CallOutcome outcome = spin().call({OK(Value::integer(1))}, limits);
  CHECK(outcome.result.error().call_error() == CallError::Cancelled);
  CHECK(polls == 1);
  OK(limits.set_cancel(nullptr));
  OK(limits.set_fuel(1000));
  CHECK(spin().call({OK(Value::integer(1))}, limits).result.error().call_error() ==
        CallError::Fuel);
  CHECK(polls == 1);
}

struct ByteMeter {
  std::size_t live = 0;
  std::size_t peak = 0;
  std::size_t cap = 0;
};

static void given_a_byte_budget_when_a_call_outgrows_it_then_it_fails_and_every_byte_is_released() {
  ByteMeter meter;
  meter.cap = 4096;
  Limits limits = OK(Limits::create());
  OK(limits.set_budget(
      [&meter](std::size_t bytes) {
        if (meter.live + bytes > meter.cap) {
          return false;
        }
        meter.live += bytes;
        meter.peak = meter.live > meter.peak ? meter.live : meter.peak;
        return true;
      },
      [&meter](std::size_t bytes) { meter.live -= bytes; }));
  klisp::CallOutcome outcome = grow().call(grow_args(), limits);
  CHECK(outcome.result.error().call_error() == CallError::Memory);
  CHECK(meter.live == 0);
  CHECK(meter.peak > 0);
  meter.cap = SIZE_MAX;
  CHECK(grow().call({OK(Value::text("a")), OK(Value::integer(3))}, limits).result.has_value());
  CHECK(meter.live == 0);
}

static void given_half_a_budget_when_set_then_it_is_refused_and_the_old_budget_stays() {
  int charges = 0;
  Limits limits = OK(Limits::create());
  OK(limits.set_budget([&charges](std::size_t) { return ++charges > 0; }, [](std::size_t) {}));
  auto half = limits.set_budget([](std::size_t) { return true; }, nullptr);
  CHECK(!half);
  CHECK(half.error().kind() == klisp::ErrorKind::InvalidArgument);
  CHECK(grow().call({OK(Value::text("a")), OK(Value::integer(3))}, limits).result.has_value());
  CHECK(charges > 0);
  OK(limits.set_budget(nullptr, nullptr));
}

static void given_limits_when_moved_then_callbacks_follow_the_new_owner() {
  int polls = 0;
  Limits limits = OK(Limits::create());
  OK(limits.set_cancel([&polls] { return ++polls > 0; }));
  Limits moved = std::move(limits);
  CHECK(spin().call({OK(Value::integer(1))}, moved).result.error().call_error() ==
        CallError::Cancelled);
  CHECK(polls == 1);
  CHECK(!limits.set_fuel(1));
}

#if defined(__cpp_exceptions)
static void given_callbacks_that_throw_when_a_call_runs_then_the_throws_become_call_errors() {
  Limits cancelling = OK(Limits::create());
  OK(cancelling.set_cancel([]() -> bool { throw std::runtime_error("cancel blew up"); }));
  CHECK(spin().call({OK(Value::integer(1))}, cancelling).result.error().call_error() ==
        CallError::Cancelled);
  Limits charging = OK(Limits::create());
  OK(charging.set_budget([](std::size_t) -> bool { throw 3; }, [](std::size_t) {}));
  CHECK(grow().call(grow_args(), charging).result.error().call_error() == CallError::Memory);
  std::size_t live = 0;
  Limits releasing = OK(Limits::create());
  OK(releasing.set_budget(
      [&live](std::size_t bytes) {
        live += bytes;
        return true;
      },
      [](std::size_t) { throw std::logic_error("release blew up"); }));
  CHECK(grow().call({OK(Value::text("a")), OK(Value::integer(3))}, releasing).result.has_value());
  CHECK(live > 0);
}
#endif

static void given_batch_calls_under_limits_then_fuel_memory_and_cancel_apply_per_row() {
  Limits limits = OK(Limits::create());
  OK(limits.set_memory_cap(4096));
  std::vector<std::vector<Value>> small_rows(
      6, {OK(Value::text("ab")), OK(Value::integer(3))});
  klisp::BatchCallOutcome ok = grow().call_batch(small_rows, limits);
  CHECK(ok.result.has_value());
  CHECK(ok.result.value().size() == 6);
  CHECK(ok.total_fuel_used > 0);

  std::vector<std::vector<Value>> mixed_rows = {
      {OK(Value::text("ab")), OK(Value::integer(3))},
      {OK(Value::text("ab")), OK(Value::integer(40))},
      {OK(Value::text("ab")), OK(Value::integer(3))},
  };
  klisp::BatchCallAllOutcome all = grow().call_batch_all(mixed_rows, limits);
  CHECK(all.result.has_value());
  CHECK(all.result.value()[0].has_value());
  CHECK(!all.result.value()[1]);
  CHECK(all.result.value()[1].error().call_error() == CallError::Memory);
  CHECK(all.result.value()[2].has_value());

  int polls = 0;
  Limits cancelling = OK(Limits::create());
  OK(cancelling.set_fuel(KLISP_DEFAULT_FUEL * 10));
  OK(cancelling.set_cancel([&polls] { return ++polls >= 1; }));
  klisp::BatchCallOutcome cancelled =
      spin().call_batch({{OK(Value::integer(1))}, {OK(Value::integer(2))}}, cancelling);
  CHECK(!cancelled.result);
  CHECK(cancelled.failed_row == 0);
  CHECK(cancelled.result.error().call_error() == CallError::Cancelled);
}

int main() {
  RUN(given_little_fuel_when_a_loop_runs_then_it_stops_with_a_fuel_error);
  RUN(given_batch_calls_under_limits_then_fuel_memory_and_cancel_apply_per_row);
  RUN(given_a_shallow_depth_limit_when_recursion_goes_deeper_then_the_body_fails);
  RUN(given_a_memory_cap_when_a_call_grows_past_it_then_it_fails_with_memory);
  RUN(given_a_cancel_callback_when_it_returns_true_then_the_call_is_cancelled);
  RUN(given_a_byte_budget_when_a_call_outgrows_it_then_it_fails_and_every_byte_is_released);
  RUN(given_half_a_budget_when_set_then_it_is_refused_and_the_old_budget_stays);
  RUN(given_limits_when_moved_then_callbacks_follow_the_new_owner);
#if defined(__cpp_exceptions)
  RUN(given_callbacks_that_throw_when_a_call_runs_then_the_throws_become_call_errors);
#endif
  return check::finish("limits");
}
