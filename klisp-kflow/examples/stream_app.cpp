#include "klisp.hpp"
#include "klisp_kflow.hpp"

#include <atomic>
#include <cinttypes>
#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <memory>
#include <string>
#include <vector>

namespace {

template <class T>
T must(klisp::result<T> res, const char *label) {
  if (!res) {
    auto msg = res.error().message();
    std::fprintf(stderr, "stream_app: %s failed: %.*s\n", label, static_cast<int>(msg.size()),
                 msg.data());
    std::exit(EXIT_FAILURE);
  }
  return std::move(res).value();
}

klisp::Value make_int(std::int64_t v) { return must(klisp::Value::integer(v), "Value::integer"); }

klisp::Dialect make_dialect() {
  auto builder = must(klisp::DialectBuilder::create(), "DialectBuilder::create");
  auto int_t = must(klisp::Type::integer(), "Type::integer");
  (void)builder.pipe_source("orders", {int_t}, int_t);
  (void)builder.command("fx-convert", {int_t}, int_t);
  return must(builder.build(), "DialectBuilder::build");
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

 private:
  std::size_t cap_;
  std::atomic<std::size_t> used_{0};
};

class ChannelPull final : public kflow::PullOperator<klisp::Value> {
 public:
  explicit ChannelPull(std::shared_ptr<kflow::Channel<klisp::Value>> ch) : ch_(std::move(ch)) {}
  ~ChannelPull() override {
    if (ch_) {
      ch_->close();
    }
  }

  kflow::Task<kflow::Result<std::optional<std::vector<klisp::Value>>, kflow::PipeError>>
  next_chunk() override {
    auto item = co_await ch_->recv();
    if (!item) {
      co_return kflow::Result<std::optional<std::vector<klisp::Value>>, kflow::PipeError>::err(
          std::move(item).error());
    }
    if (!item.value().has_value()) {
      co_return kflow::Result<std::optional<std::vector<klisp::Value>>, kflow::PipeError>::ok(
          std::nullopt);
    }
    std::vector<klisp::Value> chunk;
    chunk.push_back(std::move(*item.value()));
    co_return kflow::Result<std::optional<std::vector<klisp::Value>>, kflow::PipeError>::ok(
        std::move(chunk));
  }

 private:
  std::shared_ptr<kflow::Channel<klisp::Value>> ch_;
};

void run_async_order_pipeline(kflow::Runtime &rt, const klisp::Dialect &dialect) {
  auto fn = must(
      klisp::declare_with(dialect, "top_converted_orders",
                          "(fn [^int limit] "
                          "  (pipe/fold "
                          "    (pipe/take "
                          "      (pipe/map "
                          "        (pipe/map "
                          "          (pipe/filter (orders limit) (fn [amt] (>= amt 100))) "
                          "          (fn [amt] (+ amt 5))) "
                          "        (fn [amt] (fx-convert amt))) "
                          "      3) "
                          "    0 "
                          "    (fn [acc x] (+ acc x))))"),
      "top_converted_orders");

  klisp_kflow::PipeRegistry registry;
  registry.register_source(
      "orders",
      [&rt](const std::vector<klisp::Value> &args)
          -> kflow::Result<kflow::Pipe<klisp::Value>, kflow::PipeError> {
        std::int64_t limit = args[0].as_int().value();
        auto ch = kflow::Channel<klisp::Value>::create(2);
        rt.spawn([](std::shared_ptr<kflow::Channel<klisp::Value>> chan,
                    std::int64_t n) -> kflow::Task<void> {
          const std::int64_t amounts[] = {50, 120, 80, 200, 150, 300};
          std::int64_t count = n < 6 ? n : 6;
          for (std::int64_t i = 0; i < count; ++i) {
            auto sent = co_await chan->send(make_int(amounts[i]));
            if (!sent) {
              break;
            }
          }
          chan->close();
        }(ch, limit));
        return kflow::Result<kflow::Pipe<klisp::Value>, kflow::PipeError>::ok(
            kflow::Pipe<klisp::Value>::from_pull(
                [ch]() { return std::make_unique<ChannelPull>(ch); }));
      });
  registry.register_command(
      "fx-convert",
      [](std::vector<klisp::Value> args)
          -> kflow::Task<kflow::Result<klisp::Value, std::string>> {
        co_await kflow::Runtime::current()->yield();
        std::int64_t usd = args[0].as_int().value();
        co_return kflow::Result<klisp::Value, std::string>::ok(make_int(usd * 2));
      });

  auto res = rt.block_on(klisp_kflow::drive(fn, {make_int(6)}, registry));
  if (!res) {
    auto msg = res.error().message();
    std::fprintf(stderr, "stream_app: async_order_pipeline failed: %.*s\n",
                 static_cast<int>(msg.size()), msg.data());
    std::exit(EXIT_FAILURE);
  }
  std::printf("1. async_order_total = %" PRId64 "\n",
              must(res.value().as_int(), "async_order_total"));
}

void run_typed_fail_recover(kflow::Runtime &rt, const klisp::Dialect &dialect) {
  auto fn = must(
      klisp::declare_with(dialect, "validate_batch",
                          "(fn [^(list int) xs] "
                          "  (recover "
                          "    (pipe/collect "
                          "      (pipe/map (pipe/from-list xs) "
                          "                (fn [x] (if (< x 0) (fail \"negative\") (* x 2))))) "
                          "    err []))"),
      "validate_batch");

  klisp_kflow::PipeRegistry registry;
  auto valid = must(klisp::Value::list({make_int(10), make_int(20), make_int(30)}), "valid");
  auto invalid = must(klisp::Value::list({make_int(10), make_int(-5), make_int(30)}), "invalid");

  auto ok_res = rt.block_on(klisp_kflow::drive(fn, {valid}, registry));
  auto rec_res = rt.block_on(klisp_kflow::drive(fn, {invalid}, registry));
  if (!ok_res || !rec_res) {
    std::fprintf(stderr, "stream_app: validate_batch failed\n");
    std::exit(EXIT_FAILURE);
  }
  std::printf("2. valid = %s, recovered = %s\n", must(ok_res.value().to_edn(), "ok_edn").c_str(),
              must(rec_res.value().to_edn(), "rec_edn").c_str());
}

void run_scan_and_chunks(kflow::Runtime &rt, const klisp::Dialect &dialect) {
  auto fn = must(
      klisp::declare_with(
          dialect, "running_batches",
          "(fn [] "
          "  (pipe/collect "
          "    (pipe/chunks "
          "      (pipe/scan (pipe/from-list [10 20 30 40]) 0 (fn [acc x] (+ acc x))) "
          "      2)))"),
      "running_batches");

  klisp_kflow::PipeRegistry registry;
  auto res = rt.block_on(klisp_kflow::drive(fn, {}, registry));
  if (!res) {
    std::fprintf(stderr, "stream_app: running_batches failed\n");
    std::exit(EXIT_FAILURE);
  }
  std::printf("3. running_batches = %s\n", must(res.value().to_edn(), "batches_edn").c_str());
}

void run_memory_budget_guard(kflow::Runtime &rt, const klisp::Dialect &dialect) {
  auto fn = must(
      klisp::declare_with(
          dialect, "bounded_collect",
          "(fn [] "
          "  (recover "
          "    (pipe/collect "
          "      (pipe/from-list [\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\" "
          "                       \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\" "
          "                       \"cccccccccccccccccccccccccccccccc\"])) "
          "    err []))"),
      "bounded_collect");

  auto budget = std::make_shared<TrackingBudget>(64);
  klisp_kflow::PipeRegistry registry;
  klisp_kflow::PipeLimits limits;
  limits.budget = budget;
  klisp_kflow::DriveOptions opts;
  opts.pipe_error_policy = klisp_kflow::PipeErrorPolicy::FailFast;

  auto res = rt.block_on(klisp_kflow::drive(fn, {}, registry, limits, opts));
  bool mem_exceeded = !res && res.error().kind() == kflow::PipeErrorKind::MemoryExceeded;
  std::printf("4. budget_guard = %s, remaining_bytes = %zu\n",
              mem_exceeded ? "MemoryExceeded" : "unexpected", budget->used());
}

void run_timeout_guard(kflow::Runtime &rt, const klisp::Dialect &dialect) {
  auto fn = must(
      klisp::declare_with(
          dialect, "timed_stream",
          "(fn [] (pipe/collect (pipe/timeout (pipe/delay-by (pipe/from-list [1 2]) 100) 15)))"),
      "timed_stream");

  klisp_kflow::PipeRegistry registry;
  klisp_kflow::DriveOptions opts;
  opts.pipe_error_policy = klisp_kflow::PipeErrorPolicy::FailFast;

  auto res = rt.block_on(klisp_kflow::drive(fn, {}, registry, {}, opts));
  bool timed_out = !res && res.error().kind() == kflow::PipeErrorKind::Timeout;
  std::printf("5. timeout_guard = %s\n", timed_out ? "Timeout" : "unexpected");
}

}

int main() {
  if (!klisp::abi_matches()) {
    std::fprintf(stderr, "stream_app: klisp ABI mismatch\n");
    return EXIT_FAILURE;
  }

  auto dialect = make_dialect();
  kflow::Runtime rt(2);

  run_async_order_pipeline(rt, dialect);
  run_typed_fail_recover(rt, dialect);
  run_scan_and_chunks(rt, dialect);
  run_memory_budget_guard(rt, dialect);
  run_timeout_guard(rt, dialect);
  return EXIT_SUCCESS;
}
