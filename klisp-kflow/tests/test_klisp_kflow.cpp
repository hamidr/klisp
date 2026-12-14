#include "check.hpp"
#include "klisp.hpp"
#include "klisp_kflow.hpp"

#include <atomic>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <string>
#include <vector>

namespace {

using namespace std::chrono_literals;

template <class T>
T ok_klisp(klisp::result<T> res, const char *label) {
  if (!res) {
    auto msg = res.error().message();
    std::fprintf(stderr, "klisp error in %s: %.*s\n", label, static_cast<int>(msg.size()),
                 msg.data());
    std::abort();
  }
  return std::move(res).value();
}

klisp::Value make_int(std::int64_t v) { return ok_klisp(klisp::Value::integer(v), "make_int"); }

klisp::Dialect make_test_dialect() {
  auto builder = ok_klisp(klisp::DialectBuilder::create(), "DialectBuilder::create");
  auto int_t = ok_klisp(klisp::Type::integer(), "Type::integer");
  auto unit_t = ok_klisp(klisp::Type::unit(), "Type::unit");
  (void)builder.pipe_source("events", {int_t}, int_t);
  (void)builder.command("enrich", {int_t}, int_t);
  (void)builder.command("record", {int_t}, unit_t);
  return ok_klisp(builder.build(), "DialectBuilder::build");
}

void given_host_source_effectful_map_take_fold_when_driven_then_matches_pipe_app() {
  auto dialect = make_test_dialect();
  auto fn = ok_klisp(klisp::declare_with(dialect, "sum_top",
                                         "(fn [^int n] "
                                         "  (pipe/fold "
                                         "    (pipe/take "
                                         "      (pipe/map "
                                         "        (pipe/filter (events n) (fn [x] (> x 1))) "
                                         "        (fn [x] (enrich x))) "
                                         "      3) "
                                         "    0 "
                                         "    (fn [acc x] (+ acc x))))"),
                     "sum_top");

  klisp_kflow::PipeRegistry registry;
  registry.register_source(
      "events",
      [](const std::vector<klisp::Value> &args)
          -> kflow::Result<kflow::Pipe<klisp::Value>, kflow::PipeError> {
        std::int64_t n = args[0].as_int().value();
        std::vector<klisp::Value> items;
        for (std::int64_t i = 1; i <= n; ++i) {
          items.push_back(make_int(i));
        }
        return kflow::Result<kflow::Pipe<klisp::Value>, kflow::PipeError>::ok(
            kflow::Pipe<klisp::Value>::from_vec(std::move(items)));
      });
  registry.register_command(
      "enrich",
      [](std::vector<klisp::Value> args)
          -> kflow::Task<kflow::Result<klisp::Value, std::string>> {
        co_await kflow::Runtime::current()->yield();
        std::int64_t x = args[0].as_int().value();
        co_return kflow::Result<klisp::Value, std::string>::ok(make_int(x * 10));
      });

  kflow::Runtime rt(2);
  auto res = rt.block_on(klisp_kflow::drive(fn, {make_int(6)}, registry));
  CHECK(res.has_value());
  if (res.has_value()) {
    CHECK(ok_klisp(res.value().as_int(), "sum_top int") == 90);
  }
}

void given_stage_fail_with_recover_when_driven_then_preserves_typed_failure() {
  auto dialect = make_test_dialect();
  auto fn = ok_klisp(
      klisp::declare_with(dialect, "safe_collect",
                          "(fn [^(list int) xs] "
                          "  (recover "
                          "    (pipe/collect "
                          "      (pipe/map (pipe/from-list xs) "
                          "                (fn [x] (if (< x 0) (fail \"negative\") (* x 2))))) "
                          "    err []))"),
      "safe_collect");

  klisp_kflow::PipeRegistry registry;
  kflow::Runtime rt(2);

  auto ok_list = ok_klisp(klisp::Value::list({make_int(1), make_int(2), make_int(3)}), "ok_list");
  auto ok_res = rt.block_on(klisp_kflow::drive(fn, {ok_list}, registry));
  CHECK(ok_res.has_value());
  if (ok_res.has_value()) {
    CHECK(ok_klisp(ok_res.value().to_edn(), "ok_edn") == "[2 4 6]");
  }

  auto bad_list =
      ok_klisp(klisp::Value::list({make_int(1), make_int(-5), make_int(3)}), "bad_list");
  auto bad_res = rt.block_on(klisp_kflow::drive(fn, {bad_list}, registry));
  CHECK(bad_res.has_value());
  if (bad_res.has_value()) {
    CHECK(ok_klisp(bad_res.value().to_edn(), "bad_edn") == "[]");
  }
}

void given_iterate_unfold_scan_chunks_enumerate_zip_merge_when_driven_then_succeed() {
  auto dialect = make_test_dialect();
  klisp_kflow::PipeRegistry registry;
  kflow::Runtime rt(4);

  auto iter_fn = ok_klisp(
      klisp::declare_with(
          dialect, "iter_test",
          "(fn [] (pipe/collect (pipe/take (pipe/drop (pipe/iterate 1 (fn [x] (* x 2))) 1) 4)))"),
      "iter_test");
  auto iter_res = rt.block_on(klisp_kflow::drive(iter_fn, {}, registry));
  CHECK(iter_res.has_value());
  if (iter_res.has_value()) {
    CHECK(ok_klisp(iter_res.value().to_edn(), "iter_edn") == "[2 4 8 16]");
  }

  auto scan_chunks_fn = ok_klisp(
      klisp::declare_with(
          dialect, "scan_chunks",
          "(fn [] (pipe/collect (pipe/chunks (pipe/scan (pipe/from-list [1 2 3 4]) 0 (fn [a x] (+ a x))) 2)))"),
      "scan_chunks");
  auto sc_res = rt.block_on(klisp_kflow::drive(scan_chunks_fn, {}, registry));
  CHECK(sc_res.has_value());
  if (sc_res.has_value()) {
    CHECK(ok_klisp(sc_res.value().to_edn(), "scan_chunks_edn") == "[[1 3] [6 10]]");
  }

  auto flat_zip_fn = ok_klisp(
      klisp::declare_with(
          dialect, "flat_zip",
          "(fn [] (pipe/count (pipe/zip (pipe/flat-map (pipe/from-list [1 2]) (fn [x] (pipe/from-list (cons x (cons (* x 10) []))))) (pipe/from-list [100 200 300]))))"),
      "flat_zip");
  auto fz_res = rt.block_on(klisp_kflow::drive(flat_zip_fn, {}, registry));
  CHECK(fz_res.has_value());
  if (fz_res.has_value()) {
    CHECK(ok_klisp(fz_res.value().as_int(), "flat_zip int") == 3);
  }

  auto merge_fn = ok_klisp(
      klisp::declare_with(
          dialect, "merge_count",
          "(fn [] (pipe/count (pipe/merge (cons (pipe/from-list [1 2]) (cons (pipe/from-list [3 4 5]) [])))))"),
      "merge_count");
  auto m_res = rt.block_on(klisp_kflow::drive(merge_fn, {}, registry));
  CHECK(m_res.has_value());
  if (m_res.has_value()) {
    CHECK(ok_klisp(m_res.value().as_int(), "merge_count int") == 5);
  }
}

void given_for_each_with_command_when_driven_then_invokes_handler_per_element() {
  auto dialect = make_test_dialect();
  auto fn = ok_klisp(
      klisp::declare_with(
          dialect, "run_fe",
          "(fn [] (pipe/for-each (pipe/from-list [10 20 30]) (fn [x] (record x))))"),
      "run_fe");

  auto total = std::make_shared<std::atomic<std::int64_t>>(0);
  klisp_kflow::PipeRegistry registry;
  registry.register_command(
      "record",
      [total](std::vector<klisp::Value> args)
          -> kflow::Task<kflow::Result<klisp::Value, std::string>> {
        total->fetch_add(args[0].as_int().value(), std::memory_order_relaxed);
        co_return kflow::Result<klisp::Value, std::string>::ok(klisp::Value::unit().value());
      });

  kflow::Runtime rt(2);
  auto res = rt.block_on(klisp_kflow::drive(fn, {}, registry));
  CHECK(res.has_value());
  if (res.has_value()) {
    CHECK(ok_klisp(res.value().as_int(), "for_each count") == 3);
  }
  CHECK(total->load(std::memory_order_relaxed) == 60);
}

void given_max_elements_limit_when_exceeded_then_fails_with_budget_error() {
  auto dialect = make_test_dialect();
  auto fn = ok_klisp(
      klisp::declare_with(
          dialect, "too_many",
          "(fn [] (pipe/collect (pipe/take (pipe/iterate 0 (fn [x] (+ x 1))) 100)))"),
      "too_many");

  klisp_kflow::PipeRegistry registry;
  klisp_kflow::PipeLimits limits;
  limits.max_elements = 10;

  kflow::Runtime rt(2);
  auto res = rt.block_on(klisp_kflow::drive(fn, {}, registry, limits));
  CHECK(!res.has_value());
}

void given_timeout_stage_when_source_too_slow_then_fails_with_timeout() {
  auto dialect = make_test_dialect();
  auto fn = ok_klisp(
      klisp::declare_with(
          dialect, "slow_pipe",
          "(fn [] (pipe/collect (pipe/timeout (pipe/delay-by (pipe/from-list [1 2]) 120) 20)))"),
      "slow_pipe");

  klisp_kflow::PipeRegistry registry;
  kflow::Runtime rt(2);
  auto res = rt.block_on(klisp_kflow::drive(fn, {}, registry));
  CHECK(!res.has_value());
}

void given_pure_stage_chain_when_planned_then_fuses_into_single_op_and_splits_on_effects() {
  auto dialect = make_test_dialect();
  auto pure_fn = ok_klisp(
      klisp::declare_with(
          dialect, "pure_chain",
          "(fn [] "
          "  (pipe/map "
          "    (pipe/filter-map "
          "      (pipe/filter "
          "        (pipe/map (pipe/from-list [1 2 3 4 5]) (fn [x] (+ x 1))) "
          "        (fn [x] (> x 2))) "
          "      (fn [x] (if (> x 3) (some (* x 10)) nil))) "
          "    (fn [x] (+ x 1))))"),
      "pure_chain");

  auto pure_out = pure_fn.call({});
  CHECK(pure_out.result.has_value());
  auto pure_pipe = ok_klisp(pure_out.result.value().as_pipe(), "pure_pipe");
  auto pure_plan = klisp_kflow::plan_lowered_ops(pure_fn, pure_pipe);
  CHECK(pure_plan.has_value());
  if (pure_plan.has_value()) {
    CHECK(pure_plan.value().size() == 1);
    CHECK(pure_plan.value()[0].is_fused());
  }

  auto collect_fn = ok_klisp(
      klisp::declare_with(
          dialect, "pure_chain_collect",
          "(fn [] "
          "  (pipe/collect "
          "    (pipe/map "
          "      (pipe/filter-map "
          "        (pipe/filter "
          "          (pipe/map (pipe/from-list [1 2 3 4 5]) (fn [x] (+ x 1))) "
          "          (fn [x] (> x 2))) "
          "        (fn [x] (if (> x 3) (some (* x 10)) nil))) "
          "      (fn [x] (+ x 1)))))"),
      "pure_chain_collect");
  klisp_kflow::PipeRegistry registry;
  kflow::Runtime rt(2);
  auto collected = rt.block_on(klisp_kflow::drive(collect_fn, {}, registry));
  CHECK(collected.has_value());
  if (collected.has_value()) {
    CHECK(ok_klisp(collected.value().to_edn(), "pure_chain_edn") == "[41 51 61]");
  }

  auto mixed_fn = ok_klisp(
      klisp::declare_with(
          dialect, "mixed_chain",
          "(fn [] "
          "  (pipe/map "
          "    (pipe/map "
          "      (pipe/filter (pipe/from-list [1 2 3]) (fn [x] (> x 0))) "
          "      (fn [x] (enrich x))) "
          "    (fn [x] (+ x 1))))"),
      "mixed_chain");
  auto mixed_out = mixed_fn.call({});
  CHECK(mixed_out.result.has_value());
  auto mixed_pipe = ok_klisp(mixed_out.result.value().as_pipe(), "mixed_pipe");
  auto mixed_plan = klisp_kflow::plan_lowered_ops(mixed_fn, mixed_pipe);
  CHECK(mixed_plan.has_value());
  if (mixed_plan.has_value()) {
    CHECK(mixed_plan.value().size() == 3);
    CHECK(mixed_plan.value()[0].is_fused());
    CHECK(!mixed_plan.value()[1].is_fused());
    CHECK(mixed_plan.value()[2].is_fused());
  }
}

void given_branched_pipe_with_shared_prefix_when_planned_then_reuses_fused_segment() {
  auto dialect = make_test_dialect();
  auto fn = ok_klisp(
      klisp::declare_with(
          dialect, "shared_prefix",
          "(fn [] "
          "  (let [base (pipe/filter (pipe/map (pipe/from-list [1 2 3 4]) (fn [x] (* x 2))) (fn [x] (> x 2))) "
          "        left (pipe/map base (fn [x] (+ x 1))) "
          "        right (pipe/map base (fn [x] (+ x 10)))] "
          "    (pipe/merge (cons left (cons right [])))))"),
      "shared_prefix");

  auto out = fn.call({});
  CHECK(out.result.has_value());
  auto merged = ok_klisp(out.result.value().as_pipe(), "merged_pipe");
  auto left_pipe = ok_klisp(merged.head_input(0), "left_pipe");
  auto right_pipe = ok_klisp(merged.head_input(1), "right_pipe");

  klisp_kflow::PrefixCache cache;
  auto left_plan = klisp_kflow::plan_lowered_ops(fn, left_pipe, &cache);
  auto right_plan = klisp_kflow::plan_lowered_ops(fn, right_pipe, &cache);
  CHECK(left_plan.has_value() && right_plan.has_value());
  if (left_plan.has_value() && right_plan.has_value()) {
    CHECK(left_plan.value().size() == 1);
    CHECK(right_plan.value().size() == 1);
    auto left_steps = left_plan.value()[0].fused_run->last.steps;
    auto right_earlier = right_plan.value()[0].fused_run->earlier;
    CHECK(left_steps != nullptr);
    CHECK(right_earlier != nullptr);
    if (right_earlier != nullptr) {
      CHECK(right_earlier->last.steps.get() == left_steps.get());
      CHECK(right_earlier->last.len == 2);
    }
  }
}

void given_value_heap_budget_when_collect_exceeds_cap_then_fails_and_releases_to_zero() {
  class AtomicBudget final : public kflow::MemoryBudget {
   public:
    explicit AtomicBudget(std::size_t cap) : cap_(cap) {}
    kflow::Result<void, kflow::MemoryExceeded> charge(std::size_t bytes) override {
      std::size_t cur = used_.load(std::memory_order_relaxed);
      for (;;) {
        if (bytes > cap_ || cur > cap_ - bytes) {
          return kflow::Result<void, kflow::MemoryExceeded>::err(kflow::MemoryExceeded{});
        }
        if (used_.compare_exchange_weak(cur, cur + bytes, std::memory_order_acq_rel,
                                        std::memory_order_relaxed)) {
          return kflow::Result<void, kflow::MemoryExceeded>::ok();
        }
      }
    }
    void release(std::size_t bytes) noexcept override {
      used_.fetch_sub(bytes, std::memory_order_acq_rel);
    }
    std::size_t used() const noexcept { return used_.load(std::memory_order_acquire); }

   private:
    std::size_t cap_;
    std::atomic<std::size_t> used_{0};
  };

  auto dialect = make_test_dialect();
  auto fn = ok_klisp(
      klisp::declare_with(
          dialect, "big_strings",
          "(fn [] (pipe/collect (pipe/from-list [\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\" \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\" \"cccccccccccccccccccccccccccccccc\"])))"),
      "big_strings");

  auto budget = std::make_shared<AtomicBudget>(64);
  klisp_kflow::PipeRegistry registry;
  klisp_kflow::PipeLimits limits;
  limits.budget = budget;

  kflow::Runtime rt(2);
  auto res = rt.block_on(klisp_kflow::drive(fn, {}, registry, limits));
  CHECK(!res.has_value());
  CHECK(budget->used() == 0);
}

class TrackingBudget final : public kflow::MemoryBudget {
 public:
  explicit TrackingBudget(std::size_t cap) : cap_(cap) {}
  kflow::Result<void, kflow::MemoryExceeded> charge(std::size_t bytes) override {
    std::size_t cur = used_.load(std::memory_order_relaxed);
    for (;;) {
      if (bytes > cap_ || cur > cap_ - bytes) {
        return kflow::Result<void, kflow::MemoryExceeded>::err(kflow::MemoryExceeded{});
      }
      if (used_.compare_exchange_weak(cur, cur + bytes, std::memory_order_acq_rel,
                                      std::memory_order_relaxed)) {
        std::size_t next = cur + bytes;
        std::size_t prev_peak = peak_.load(std::memory_order_relaxed);
        while (next > prev_peak &&
               !peak_.compare_exchange_weak(prev_peak, next, std::memory_order_acq_rel,
                                            std::memory_order_relaxed)) {
        }
        return kflow::Result<void, kflow::MemoryExceeded>::ok();
      }
    }
  }
  void release(std::size_t bytes) noexcept override {
    std::size_t cur = used_.load(std::memory_order_relaxed);
    for (;;) {
      std::size_t next = cur > bytes ? cur - bytes : 0;
      if (used_.compare_exchange_weak(cur, next, std::memory_order_acq_rel,
                                      std::memory_order_relaxed)) {
        return;
      }
    }
  }
  std::size_t used() const noexcept { return used_.load(std::memory_order_acquire); }
  std::size_t peak() const noexcept { return peak_.load(std::memory_order_acquire); }

 private:
  std::size_t cap_;
  std::atomic<std::size_t> used_{0};
  std::atomic<std::size_t> peak_{0};
};

void given_precancelled_token_when_drive_runs_then_aborts_before_step_with_cancelled() {
  auto dialect = make_test_dialect();
  auto fn = ok_klisp(klisp::declare_with(dialect, "cmd_once", "(fn [] (enrich 1))"), "cmd_once");
  auto invoked = std::make_shared<std::atomic<int>>(0);
  klisp_kflow::PipeRegistry registry;
  registry.register_command(
      "enrich",
      [invoked](std::vector<klisp::Value>) -> kflow::Task<kflow::Result<klisp::Value, std::string>> {
        invoked->fetch_add(1, std::memory_order_relaxed);
        co_return kflow::Result<klisp::Value, std::string>::ok(make_int(1));
      });
  klisp_kflow::PipeLimits limits;
  limits.cancel.cancel();

  kflow::Runtime rt(2);
  auto res = rt.block_on(klisp_kflow::drive(fn, {}, registry, limits));
  CHECK(!res.has_value());
  if (!res.has_value()) {
    CHECK(res.error().kind() == kflow::PipeErrorKind::Cancelled);
  }
  CHECK(invoked->load(std::memory_order_relaxed) == 0);
}

void given_fail_fast_policy_when_pipe_exceeds_memory_then_drive_returns_memory_exceeded() {
  auto dialect = make_test_dialect();
  auto fn = ok_klisp(
      klisp::declare_with(
          dialect, "recover_mem",
          "(fn [] "
          "  (recover "
          "    (pipe/collect (pipe/from-list [\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\" \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\" \"cccccccccccccccccccccccccccccccc\"])) "
          "    err []))"),
      "recover_mem");
  auto budget = std::make_shared<TrackingBudget>(64);
  klisp_kflow::PipeRegistry registry;
  klisp_kflow::PipeLimits limits;
  limits.budget = budget;
  klisp_kflow::DriveOptions opts;
  opts.pipe_error_policy = klisp_kflow::PipeErrorPolicy::FailFast;

  kflow::Runtime rt(2);
  auto res = rt.block_on(klisp_kflow::drive(fn, {}, registry, limits, opts));
  CHECK(!res.has_value());
  if (!res.has_value()) {
    CHECK(res.error().kind() == kflow::PipeErrorKind::MemoryExceeded);
  }
  CHECK(budget->used() == 0);
}

void given_multiple_pipes_in_drive_when_total_fuel_exceeded_then_second_pipe_fails() {
  auto dialect = make_test_dialect();
  auto fn = ok_klisp(
      klisp::declare_with(
          dialect, "two_pipes",
          "(fn [] "
          "  (let [a (pipe/count (pipe/map (pipe/from-list [1 2 3 4 5]) (fn [x] (+ x 1)))) "
          "        b (pipe/count (pipe/map (pipe/from-list [1 2 3 4 5]) (fn [x] (+ x 2))))] "
          "    (+ a b)))"),
      "two_pipes");
  klisp_kflow::PipeRegistry registry;
  klisp_kflow::PipeLimits limits;
  limits.per_element_fuel = 1000;
  limits.max_total_fuel = 25;
  klisp_kflow::DriveOptions opts;
  opts.pipe_error_policy = klisp_kflow::PipeErrorPolicy::FailFast;

  kflow::Runtime rt(2);
  auto res = rt.block_on(klisp_kflow::drive(fn, {}, registry, limits, opts));
  CHECK(!res.has_value());
}

void given_growing_fold_accumulator_when_budget_exceeded_then_fails_and_releases_to_zero() {
  auto dialect = make_test_dialect();
  auto fn = ok_klisp(
      klisp::declare_with(
          dialect, "grow_fold",
          "(fn [] "
          "  (pipe/fold (pipe/from-list [\"aaaaaaaaaaaaaaaa\" \"bbbbbbbbbbbbbbbb\" \"cccccccccccccccc\" \"dddddddddddddddd\" \"eeeeeeeeeeeeeeee\"]) "
          "             [] "
          "             (fn [acc x] (cons x acc))))"),
      "grow_fold");
  auto budget = std::make_shared<TrackingBudget>(96);
  klisp_kflow::PipeRegistry registry;
  klisp_kflow::PipeLimits limits;
  limits.budget = budget;
  klisp_kflow::DriveOptions opts;
  opts.pipe_error_policy = klisp_kflow::PipeErrorPolicy::FailFast;

  kflow::Runtime rt(2);
  auto res = rt.block_on(klisp_kflow::drive(fn, {}, registry, limits, opts));
  CHECK(!res.has_value());
  if (!res.has_value()) {
    CHECK(res.error().kind() == kflow::PipeErrorKind::MemoryExceeded);
  }
  CHECK(budget->peak() > 0);
  CHECK(budget->used() == 0);
}

void given_growing_scan_accumulator_when_budget_exceeded_then_fails_and_releases_to_zero() {
  auto dialect = make_test_dialect();
  auto fn = ok_klisp(
      klisp::declare_with(
          dialect, "grow_scan",
          "(fn [] "
          "  (pipe/count (pipe/scan (pipe/from-list [\"aaaaaaaaaaaaaaaa\" \"bbbbbbbbbbbbbbbb\" \"cccccccccccccccc\" \"dddddddddddddddd\" \"eeeeeeeeeeeeeeee\"]) "
          "                         [] "
          "                         (fn [acc x] (cons x acc)))))"),
      "grow_scan");
  auto budget = std::make_shared<TrackingBudget>(96);
  klisp_kflow::PipeRegistry registry;
  klisp_kflow::PipeLimits limits;
  limits.budget = budget;
  klisp_kflow::DriveOptions opts;
  opts.pipe_error_policy = klisp_kflow::PipeErrorPolicy::FailFast;

  kflow::Runtime rt(2);
  auto res = rt.block_on(klisp_kflow::drive(fn, {}, registry, limits, opts));
  CHECK(!res.has_value());
  if (!res.has_value()) {
    CHECK(res.error().kind() == kflow::PipeErrorKind::MemoryExceeded);
  }
  CHECK(budget->peak() > 0);
  CHECK(budget->used() == 0);
}

void given_byte_cap_budget_when_released_past_zero_then_clamps_to_zero() {
  klisp_kflow::detail::ByteCapBudget cap(100);
  CHECK(cap.charge(40).has_value());
  cap.release(80);
  CHECK(cap.charge(100).has_value());
}

void given_pipe_exceeding_max_pipe_operators_when_lowered_then_refused() {
  auto dialect = make_test_dialect();
  auto fn = ok_klisp(
      klisp::declare_with(
          dialect, "many_ops",
          "(fn [] (pipe/collect (pipe/take (pipe/drop (pipe/chunks (pipe/from-list [1 2 3 4]) 2) 0) 2)))"),
      "many_ops");
  klisp_kflow::PipeRegistry registry;
  klisp_kflow::PipeLimits limits;
  limits.max_pipe_operators = 2;
  klisp_kflow::DriveOptions opts;
  opts.pipe_error_policy = klisp_kflow::PipeErrorPolicy::FailFast;

  kflow::Runtime rt(2);
  auto res = rt.block_on(klisp_kflow::drive(fn, {}, registry, limits, opts));
  CHECK(!res.has_value());
}

void given_prefix_cache_when_first_pipe_drops_then_cache_retains_pipe_preventing_aba() {
  auto dialect = make_test_dialect();
  auto fn1 = ok_klisp(
      klisp::declare_with(
          dialect, "p1",
          "(fn [] (pipe/map (pipe/from-list [1 2 3]) (fn [x] (+ x 10))))"),
      "p1");
  auto fn2 = ok_klisp(
      klisp::declare_with(
          dialect, "p2",
          "(fn [] (pipe/map (pipe/from-list [1 2 3]) (fn [x] (+ x 20))))"),
      "p2");

  klisp_kflow::PrefixCache cache;
  {
    auto out1 = fn1.call({});
    auto pipe1 = ok_klisp(out1.result.value().as_pipe(), "pipe1");
    auto plan1 = klisp_kflow::plan_lowered_ops(fn1, pipe1, &cache);
    CHECK(plan1.has_value());
  }
  CHECK(cache.retained_pipe_count() >= 1);
  auto out2 = fn2.call({});
  auto pipe2 = ok_klisp(out2.result.value().as_pipe(), "pipe2");
  auto plan2 = klisp_kflow::plan_lowered_ops(fn2, pipe2, &cache);
  CHECK(plan2.has_value());
  cache.clear();
  CHECK(cache.retained_pipe_count() == 0);
}

void given_deeply_nested_merge_tree_when_lowered_then_succeeds_iteratively() {
  auto dialect = make_test_dialect();
  auto fn = ok_klisp(
      klisp::declare_with(
          dialect, "deep_merge",
          "(fn [^int depth] "
          "  (loop [i 0 p (pipe/once 1)] "
          "    (if (>= i depth) "
          "      (pipe/count p) "
          "      (recur (+ i 1) (pipe/merge (cons p (cons (pipe/empty) [])))))))"),
      "deep_merge");
  klisp_kflow::PipeRegistry registry;
  klisp_kflow::PipeLimits limits;
  limits.max_pipe_operators = 4096;
  kflow::Runtime rt(2);
  auto res = rt.block_on(klisp_kflow::drive(fn, {make_int(300)}, registry, limits));
  CHECK(res.has_value());
  if (res.has_value()) {
    CHECK(ok_klisp(res.value().as_int(), "deep_merge count") == 1);
  }
}

void given_unfold_enumerate_first_when_driven_then_produce_expected_values() {
  auto dialect = make_test_dialect();
  klisp_kflow::PipeRegistry registry;
  kflow::Runtime rt(2);

  auto unfold_fn = ok_klisp(
      klisp::declare_with(
          dialect, "unfold_enum",
          "(fn [] "
          "  (pipe/collect "
          "    (pipe/map "
          "      (pipe/enumerate "
          "        (pipe/unfold 1 (fn [s] (if (> s 3) nil (some (tuple (* s 10) (+ s 1))))))) "
          "      (fn [pair] (match pair (tuple a b) (+ a b))))))"),
      "unfold_enum");
  auto u_res = rt.block_on(klisp_kflow::drive(unfold_fn, {}, registry));
  CHECK(u_res.has_value());
  if (u_res.has_value()) {
    CHECK(ok_klisp(u_res.value().to_edn(), "unfold_enum edn") == "[10 21 32]");
  }

  auto first_some_fn = ok_klisp(
      klisp::declare_with(dialect, "first_some",
                          "(fn [] (pipe/first (pipe/from-list [42 99])))"),
      "first_some");
  auto fs_res = rt.block_on(klisp_kflow::drive(first_some_fn, {}, registry));
  CHECK(fs_res.has_value());
  if (fs_res.has_value()) {
    CHECK(ok_klisp(fs_res.value().is_some(), "first_some is_some"));
    CHECK(ok_klisp(ok_klisp(fs_res.value().some_value(), "first_some val").as_int(),
                   "first_some int") == 42);
  }

  auto first_none_fn = ok_klisp(
      klisp::declare_with(dialect, "first_none",
                          "(fn [] (pipe/first (pipe/map (pipe/empty) (fn [^int x] x))))"),
      "first_none");
  auto fn_res = rt.block_on(klisp_kflow::drive(first_none_fn, {}, registry));
  CHECK(fn_res.has_value());
  if (fn_res.has_value()) {
    CHECK(!ok_klisp(fn_res.value().is_some(), "first_none is_none"));
  }
}

void given_chunks_timeout_throttle_debounce_when_driven_then_complete() {
  auto dialect = make_test_dialect();
  klisp_kflow::PipeRegistry registry;
  kflow::Runtime rt(2);

  auto ct_fn = ok_klisp(
      klisp::declare_with(
          dialect, "ct_test",
          "(fn [] (pipe/collect (pipe/chunks-timeout (pipe/from-list [1 2 3]) 2 50)))"),
      "ct_test");
  auto ct_res = rt.block_on(klisp_kflow::drive(ct_fn, {}, registry));
  CHECK(ct_res.has_value());
  if (ct_res.has_value()) {
    CHECK(ok_klisp(ct_res.value().to_edn(), "ct_edn") == "[[1 2] [3]]");
  }

  auto th_fn = ok_klisp(
      klisp::declare_with(
          dialect, "th_test",
          "(fn [] (pipe/count (pipe/throttle (pipe/from-list [1 2 3]) 1)))"),
      "th_test");
  auto th_res = rt.block_on(klisp_kflow::drive(th_fn, {}, registry));
  CHECK(th_res.has_value());
  if (th_res.has_value()) {
    CHECK(ok_klisp(th_res.value().as_int(), "th_count") >= 1);
  }

  auto db_fn = ok_klisp(
      klisp::declare_with(
          dialect, "db_test",
          "(fn [] (pipe/count (pipe/debounce (pipe/from-list [1 2 3]) 5)))"),
      "db_test");
  auto db_res = rt.block_on(klisp_kflow::drive(db_fn, {}, registry));
  CHECK(db_res.has_value());
  if (db_res.has_value()) {
    CHECK(ok_klisp(db_res.value().as_int(), "db_count") >= 1);
  }
}

void given_nested_pipe_in_effectful_stage_when_driven_then_succeeds() {
  auto dialect = make_test_dialect();
  auto fn = ok_klisp(
      klisp::declare_with(
          dialect, "nested_pipe",
          "(fn [] "
          "  (pipe/collect "
          "    (pipe/map (pipe/from-list [1 2 3]) "
          "              (fn [x] (pipe/fold (pipe/from-list [x (* x 10)]) 0 (fn [a b] (+ a b)))))))"),
      "nested_pipe");
  klisp_kflow::PipeRegistry registry;
  kflow::Runtime rt(2);
  auto res = rt.block_on(klisp_kflow::drive(fn, {}, registry));
  CHECK(res.has_value());
  if (res.has_value()) {
    CHECK(ok_klisp(res.value().to_edn(), "nested_pipe edn") == "[11 22 33]");
  }
}

void given_mid_stream_cancellation_in_command_when_driven_then_aborts_with_cancelled() {
  auto dialect = make_test_dialect();
  auto fn = ok_klisp(
      klisp::declare_with(
          dialect, "cancel_mid",
          "(fn [] (pipe/collect (pipe/map (pipe/from-list [1 2 3 4]) (fn [x] (enrich x)))))"),
      "cancel_mid");
  klisp_kflow::PipeLimits limits;
  auto token = limits.cancel;
  auto calls = std::make_shared<std::atomic<int>>(0);
  klisp_kflow::PipeRegistry registry;
  registry.register_command(
      "enrich",
      [token, calls](std::vector<klisp::Value> args)
          -> kflow::Task<kflow::Result<klisp::Value, std::string>> {
        if (calls->fetch_add(1, std::memory_order_relaxed) == 1) {
          token.cancel();
        }
        co_return kflow::Result<klisp::Value, std::string>::ok(args[0]);
      });
  klisp_kflow::DriveOptions opts;
  opts.pipe_error_policy = klisp_kflow::PipeErrorPolicy::FailFast;

  kflow::Runtime rt(2);
  auto res = rt.block_on(klisp_kflow::drive(fn, {}, registry, limits, opts));
  CHECK(!res.has_value());
  if (!res.has_value()) {
    CHECK(res.error().kind() == kflow::PipeErrorKind::Cancelled);
  }
  CHECK(calls->load(std::memory_order_relaxed) <= 2);
}

void given_concurrent_pipes_sharing_budget_when_run_then_bounded_and_releases_to_zero() {
  auto dialect = make_test_dialect();
  auto fn = ok_klisp(
      klisp::declare_with(
          dialect, "shared_bud",
          "(fn [] "
          "  (pipe/collect "
          "    (pipe/map (pipe/from-list [\"aaaaaaaaaaaaaaaa\" \"bbbbbbbbbbbbbbbb\" \"cccccccccccccccc\"]) "
          "              (fn [x] (let [_ (record 1)] x)))))"),
      "shared_bud");
  auto budget = std::make_shared<TrackingBudget>(1024 * 1024);
  klisp_kflow::PipeRegistry registry;
  registry.register_command(
      "record",
      [](std::vector<klisp::Value>) -> kflow::Task<kflow::Result<klisp::Value, std::string>> {
        co_await kflow::Runtime::current()->yield();
        co_return kflow::Result<klisp::Value, std::string>::ok(klisp::Value::unit().value());
      });

  kflow::Runtime rt(4);
  auto done_count = std::make_shared<std::atomic<int>>(0);
  auto all_ok = std::make_shared<std::atomic<bool>>(true);
  auto runner = [&]() -> kflow::Task<void> {
    std::vector<kflow::Task<kflow::Result<klisp::Value, kflow::PipeError>>> tasks;
    for (int i = 0; i < 4; ++i) {
      klisp_kflow::PipeLimits lim;
      lim.budget = budget;
      klisp_kflow::DriveOptions opts;
      opts.pipe_error_policy = klisp_kflow::PipeErrorPolicy::FailFast;
      tasks.push_back(klisp_kflow::drive(fn, {}, registry, lim, opts));
    }
    for (auto &t : tasks) {
      auto r = co_await std::move(t);
      if (!r.has_value()) {
        all_ok->store(false, std::memory_order_relaxed);
      }
      done_count->fetch_add(1, std::memory_order_relaxed);
    }
  };
  rt.block_on(runner());
  CHECK(done_count->load(std::memory_order_relaxed) == 4);
  CHECK(all_ok->load(std::memory_order_relaxed));
  CHECK(budget->peak() > 0);
  CHECK(budget->used() == 0);
}

}

int main() {
  if (!klisp::abi_matches()) {
    return 2;
  }
  RUN(given_host_source_effectful_map_take_fold_when_driven_then_matches_pipe_app);
  RUN(given_stage_fail_with_recover_when_driven_then_preserves_typed_failure);
  RUN(given_iterate_unfold_scan_chunks_enumerate_zip_merge_when_driven_then_succeed);
  RUN(given_for_each_with_command_when_driven_then_invokes_handler_per_element);
  RUN(given_max_elements_limit_when_exceeded_then_fails_with_budget_error);
  RUN(given_timeout_stage_when_source_too_slow_then_fails_with_timeout);
  RUN(given_pure_stage_chain_when_planned_then_fuses_into_single_op_and_splits_on_effects);
  RUN(given_branched_pipe_with_shared_prefix_when_planned_then_reuses_fused_segment);
  RUN(given_value_heap_budget_when_collect_exceeds_cap_then_fails_and_releases_to_zero);
  RUN(given_precancelled_token_when_drive_runs_then_aborts_before_step_with_cancelled);
  RUN(given_fail_fast_policy_when_pipe_exceeds_memory_then_drive_returns_memory_exceeded);
  RUN(given_multiple_pipes_in_drive_when_total_fuel_exceeded_then_second_pipe_fails);
  RUN(given_growing_fold_accumulator_when_budget_exceeded_then_fails_and_releases_to_zero);
  RUN(given_growing_scan_accumulator_when_budget_exceeded_then_fails_and_releases_to_zero);
  RUN(given_byte_cap_budget_when_released_past_zero_then_clamps_to_zero);
  RUN(given_pipe_exceeding_max_pipe_operators_when_lowered_then_refused);
  RUN(given_prefix_cache_when_first_pipe_drops_then_cache_retains_pipe_preventing_aba);
  RUN(given_deeply_nested_merge_tree_when_lowered_then_succeeds_iteratively);
  RUN(given_unfold_enumerate_first_when_driven_then_produce_expected_values);
  RUN(given_chunks_timeout_throttle_debounce_when_driven_then_complete);
  RUN(given_nested_pipe_in_effectful_stage_when_driven_then_succeeds);
  RUN(given_mid_stream_cancellation_in_command_when_driven_then_aborts_with_cancelled);
  RUN(given_concurrent_pipes_sharing_budget_when_run_then_bounded_and_releases_to_zero);
  return check::finish("test_klisp_kflow");
}
