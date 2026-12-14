#ifndef KLISP_KFLOW_HPP
#define KLISP_KFLOW_HPP

#include "klisp.hpp"
#include "kflow/kflow.hpp"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstddef>
#include <cstdint>
#include <functional>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <unordered_map>
#include <utility>
#include <vector>

namespace klisp_kflow {

using kflow::CancelToken;
using kflow::MemoryBudget;
using kflow::MemoryContext;
using kflow::MemoryExceeded;
using kflow::Pipe;
using kflow::PipeError;
using kflow::PullOperator;
using kflow::Result;
using kflow::Task;

/// Typed klisp `fail` payload carried inside PipeError::Custom.
struct StageFailureError {
  ::klisp::Value value;
};

/// Resource, fuel, element, step, operator, and cancellation limits for klisp pipe execution.
struct PipeLimits {
  std::uint64_t per_element_fuel = KLISP_DEFAULT_FUEL;
  std::uint64_t max_total_fuel = KLISP_DEFAULT_FUEL * 16;
  std::size_t max_elements = 100000;
  std::optional<std::size_t> max_memory_bytes;
  std::shared_ptr<MemoryBudget> budget;
  std::size_t max_depth = KLISP_DEFAULT_MAX_DEPTH;
  std::size_t max_pipe_operators = KLISP_DEFAULT_MAX_PIPE_OPERATORS;
  std::size_t max_steps_per_element = KLISP_DEFAULT_MAX_STEPS;
  CancelToken cancel;
};

/// How `drive()` handles infrastructure PipeErrors returned by pipe terminals.
enum class PipeErrorPolicy {
  /// Record PipeError as a string pipe error in the journal (default).
  JournalError,
  /// Abort driving immediately and return the PipeError.
  FailFast,
};

/// Configuration for `drive()`.
struct DriveOptions {
  std::uint64_t step_fuel = KLISP_DEFAULT_FUEL;
  std::size_t max_steps = KLISP_DEFAULT_MAX_STEPS;
  PipeErrorPolicy pipe_error_policy = PipeErrorPolicy::JournalError;
};

/// Registry mapping Dialect::pipe_source names and Dialect::command names to host handlers.
class PipeRegistry {
 public:
  using SourceFactory =
      std::function<Result<Pipe<::klisp::Value>, PipeError>(const std::vector<::klisp::Value> &)>;
  using CommandHandler =
      std::function<Task<Result<::klisp::Value, std::string>>(std::vector<::klisp::Value>)>;

  PipeRegistry &register_source(std::string name, SourceFactory factory) {
    sources_[std::move(name)] = std::make_shared<SourceFactory>(std::move(factory));
    return *this;
  }

  PipeRegistry &register_command(std::string name, CommandHandler handler) {
    commands_[std::move(name)] = std::make_shared<CommandHandler>(std::move(handler));
    return *this;
  }

  std::shared_ptr<SourceFactory> find_source(std::string_view name) const {
    auto it = sources_.find(std::string(name));
    if (it == sources_.end()) {
      return {};
    }
    return it->second;
  }

  std::shared_ptr<CommandHandler> find_command(std::string_view name) const {
    auto it = commands_.find(std::string(name));
    if (it == commands_.end()) {
      return {};
    }
    return it->second;
  }

 private:
  std::unordered_map<std::string, std::shared_ptr<SourceFactory>> sources_;
  std::unordered_map<std::string, std::shared_ptr<CommandHandler>> commands_;
};

/// Discriminant for a pure fusable stage step.
enum class FusedStepKind {
  Map,
  Filter,
  FilterMap,
};

/// One pure stage step inside a fused run.
struct FusedStep {
  FusedStepKind kind;
  ::klisp::Func func;
};

/// Prefix slice (0..len) of a shared immutable array of fused steps.
struct FusedSegment {
  std::shared_ptr<const std::vector<FusedStep>> steps;
  std::size_t len = 0;
};

/// Persistent singly-linked list of fused segments with iterative destruction.
struct FusedRun {
  FusedSegment last;
  std::shared_ptr<FusedRun> earlier;

  FusedRun(FusedSegment seg, std::shared_ptr<FusedRun> prev)
      : last(std::move(seg)), earlier(std::move(prev)) {}

  ~FusedRun() {
    auto cur = std::move(earlier);
    while (cur && cur.use_count() == 1) {
      auto next = std::move(cur->earlier);
      cur = std::move(next);
    }
  }
};

/// One lowered operator in a planned pipe: either a fused pure run or one stage index.
struct LoweredOp {
  std::shared_ptr<FusedRun> fused_run;
  std::size_t stage_index = 0;

  bool is_fused() const noexcept { return fused_run != nullptr; }

  static LoweredOp fused(std::shared_ptr<FusedRun> run) {
    return LoweredOp{std::move(run), 0};
  }

  static LoweredOp stage(std::size_t idx) { return LoweredOp{{}, idx}; }
};

/// Persistent singly-linked list of lowered ops with iterative destruction.
struct OpListNode {
  LoweredOp op;
  std::shared_ptr<const OpListNode> prev;

  OpListNode(LoweredOp o, std::shared_ptr<const OpListNode> p)
      : op(std::move(o)), prev(std::move(p)) {}

  ~OpListNode() {
    auto cur = std::move(prev);
    while (cur && cur.use_count() == 1) {
      auto next = std::move(const_cast<OpListNode *>(cur.get())->prev);
      cur = std::move(next);
    }
  }
};

/// Cache keyed by klisp StagePrefixId so branched pipes reuse fused segments in O(1) memory.
/// Retains strong handles to cached pipes so StagePrefixId addresses cannot collide via ABA reuse.
class PrefixCache {
 public:
  std::shared_ptr<const OpListNode> find(std::uint64_t prefix_id) const {
    auto it = entries_.find(prefix_id);
    if (it == entries_.end()) {
      return {};
    }
    return it->second;
  }

  void insert(std::uint64_t prefix_id, std::shared_ptr<const OpListNode> node) {
    entries_.emplace(prefix_id, std::move(node));
  }

  void retain_pipe(const ::klisp::Pipe &pipe) { retained_pipes_.push_back(pipe); }

  std::size_t retained_pipe_count() const noexcept { return retained_pipes_.size(); }

  void clear() {
    entries_.clear();
    retained_pipes_.clear();
  }

 private:
  std::unordered_map<std::uint64_t, std::shared_ptr<const OpListNode>> entries_;
  std::vector<::klisp::Pipe> retained_pipes_;
};

namespace detail {

class ByteCapBudget final : public MemoryBudget {
 public:
  explicit ByteCapBudget(std::size_t cap) : cap_(cap) {}

  Result<void, MemoryExceeded> charge(std::size_t bytes) override {
    std::size_t cur = used_.load(std::memory_order_relaxed);
    for (;;) {
      if (bytes > cap_ || cur > cap_ - bytes) {
        return Result<void, MemoryExceeded>::err(MemoryExceeded{});
      }
      if (used_.compare_exchange_weak(cur, cur + bytes, std::memory_order_acq_rel,
                                      std::memory_order_relaxed)) {
        return Result<void, MemoryExceeded>::ok();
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

 private:
  std::size_t cap_;
  std::atomic<std::size_t> used_{0};
};

inline std::size_t value_heap_bytes(const ::klisp::Value &v) {
  auto bytes = v.heap_bytes();
  return bytes ? bytes.value() : sizeof(::klisp::Value);
}

inline std::size_t values_heap_bytes(const std::vector<::klisp::Value> &values) {
  std::size_t total = 0;
  for (const auto &v : values) {
    std::size_t b = value_heap_bytes(v);
    total = (total > SIZE_MAX - b) ? SIZE_MAX : (total + b);
  }
  return total;
}

class BudgetGuard {
 public:
  explicit BudgetGuard(std::shared_ptr<MemoryBudget> budget) : budget_(std::move(budget)) {}
  BudgetGuard(const BudgetGuard &) = delete;
  BudgetGuard &operator=(const BudgetGuard &) = delete;
  BudgetGuard(BudgetGuard &&other) noexcept
      : budget_(std::move(other.budget_)), charged_(other.charged_) {
    other.charged_ = 0;
  }
  BudgetGuard &operator=(BudgetGuard &&other) noexcept {
    if (this != &other) {
      release_all();
      budget_ = std::move(other.budget_);
      charged_ = other.charged_;
      other.charged_ = 0;
    }
    return *this;
  }
  ~BudgetGuard() { release_all(); }

  Result<void, PipeError> charge(std::size_t bytes, const CancelToken &cancel) {
    if (!budget_ || bytes == 0) {
      return Result<void, PipeError>::ok();
    }
    if (charged_ > SIZE_MAX - bytes) {
      cancel.cancel();
      return Result<void, PipeError>::err(PipeError::memory_exceeded());
    }
    auto res = budget_->charge(bytes);
    if (!res) {
      cancel.cancel();
      return Result<void, PipeError>::err(PipeError::memory_exceeded());
    }
    charged_ += bytes;
    return Result<void, PipeError>::ok();
  }

  Result<void, PipeError> set_bytes(std::size_t target, const CancelToken &cancel) {
    if (!budget_) {
      return Result<void, PipeError>::ok();
    }
    if (target > charged_) {
      return charge(target - charged_, cancel);
    }
    if (target < charged_) {
      std::size_t delta = charged_ - target;
      budget_->release(delta);
      charged_ = target;
    }
    return Result<void, PipeError>::ok();
  }

  void release_all() noexcept {
    if (budget_ && charged_ > 0) {
      budget_->release(charged_);
      charged_ = 0;
    }
  }

 private:
  std::shared_ptr<MemoryBudget> budget_;
  std::size_t charged_ = 0;
};

struct ScanState {
  ::klisp::Value acc;
  BudgetGuard guard;
  bool charged_init = false;

  ScanState(::klisp::Value init, std::shared_ptr<MemoryBudget> budget)
      : acc(std::move(init)), guard(std::move(budget)) {}
};

inline Result<std::shared_ptr<::klisp::Limits>, PipeError> build_klisp_limits(
    std::uint64_t fuel, std::size_t max_depth, std::size_t max_pipe_operators,
    std::size_t max_steps, const CancelToken &cancel,
    const std::shared_ptr<MemoryBudget> &budget) {
  auto kl = ::klisp::Limits::create();
  if (!kl) {
    return Result<std::shared_ptr<::klisp::Limits>, PipeError>::err(
        PipeError::custom_message(std::string(kl.error().message())));
  }
  auto klimits = std::make_shared<::klisp::Limits>(std::move(kl).value());
  (void)klimits->set_fuel(fuel);
  (void)klimits->set_max_depth(max_depth);
  (void)klimits->set_max_pipe_operators(max_pipe_operators);
  (void)klimits->set_max_steps(max_steps);
  (void)klimits->set_cancel([cancel]() { return cancel.is_cancelled(); });
  if (budget) {
    (void)klimits->set_budget(
        [budget](std::size_t bytes) { return budget->charge(bytes).has_value(); },
        [budget](std::size_t bytes) { budget->release(bytes); });
  }
  return Result<std::shared_ptr<::klisp::Limits>, PipeError>::ok(std::move(klimits));
}

class StreamBudgetState {
 public:
  std::uint64_t total_fuel() const noexcept {
    return total_fuel_.load(std::memory_order_relaxed);
  }

  std::size_t total_elements() const noexcept {
    return total_elements_.load(std::memory_order_relaxed);
  }

  std::shared_ptr<MemoryBudget> resolved_budget(const PipeLimits &limits) {
    std::lock_guard<std::mutex> lock(budget_mutex_);
    if (!budget_initialized_) {
      budget_initialized_ = true;
      if (limits.budget) {
        budget_ = limits.budget;
      } else if (limits.max_memory_bytes.has_value()) {
        budget_ = std::make_shared<ByteCapBudget>(*limits.max_memory_bytes);
      }
    }
    return budget_;
  }

  Result<std::shared_ptr<::klisp::Limits>, PipeError> element_limits(const PipeLimits &limits) {
    auto budget = resolved_budget(limits);
    std::lock_guard<std::mutex> lock(budget_mutex_);
    if (!element_limits_) {
      auto built = build_klisp_limits(limits.per_element_fuel, limits.max_depth,
                                      limits.max_pipe_operators, limits.max_steps_per_element,
                                      limits.cancel, budget);
      if (!built) {
        return built;
      }
      element_limits_ = std::move(built).value();
    }
    return Result<std::shared_ptr<::klisp::Limits>, PipeError>::ok(element_limits_);
  }

  Result<void, PipeError> check_cancel(const PipeLimits &limits) const {
    if (limits.cancel.is_cancelled()) {
      return Result<void, PipeError>::err(PipeError::cancelled());
    }
    return Result<void, PipeError>::ok();
  }

  Result<void, PipeError> charge_element(const PipeLimits &limits) {
    auto ok = check_cancel(limits);
    if (!ok) {
      return ok;
    }
    std::size_t prev = total_elements_.fetch_add(1, std::memory_order_relaxed);
    if (prev + 1 > limits.max_elements) {
      limits.cancel.cancel();
      return Result<void, PipeError>::err(
          PipeError::custom_message("pipe budget exceeded: max_elements"));
    }
    return Result<void, PipeError>::ok();
  }

  Result<void, PipeError> charge_fuel(std::uint64_t used, const PipeLimits &limits) {
    std::uint64_t prev = total_fuel_.fetch_add(used, std::memory_order_relaxed);
    if (used > limits.max_total_fuel || prev > limits.max_total_fuel - used) {
      limits.cancel.cancel();
      return Result<void, PipeError>::err(
          PipeError::custom_message("pipe budget exceeded: max_total_fuel"));
    }
    return Result<void, PipeError>::ok();
  }

 private:
  std::atomic<std::uint64_t> total_fuel_{0};
  std::atomic<std::size_t> total_elements_{0};
  std::mutex budget_mutex_;
  bool budget_initialized_ = false;
  std::shared_ptr<MemoryBudget> budget_;
  std::shared_ptr<::klisp::Limits> element_limits_;
};

inline PipeError klisp_error_to_pipe_error(const ::klisp::Error &err, const PipeLimits &limits) {
  switch (err.call_error()) {
    case ::klisp::CallError::Fuel:
      limits.cancel.cancel();
      return PipeError::custom_message("pipe budget exceeded: per-element fuel exceeded");
    case ::klisp::CallError::Cancelled:
      limits.cancel.cancel();
      return PipeError::cancelled();
    case ::klisp::CallError::Memory:
      limits.cancel.cancel();
      return PipeError::memory_exceeded();
    case ::klisp::CallError::Steps:
      limits.cancel.cancel();
      return PipeError::custom_message("pipe budget exceeded: max_steps_per_element exceeded");
    case ::klisp::CallError::Failed:
      if (auto failed = err.failed_value()) {
        return PipeError::custom<StageFailureError>(StageFailureError{std::move(*failed)},
                                                    std::string(err.message()));
      }
      return PipeError::custom_message(std::string(err.message()));
    default:
      return PipeError::custom_message(std::string(err.message()));
  }
}

inline Result<::klisp::Value, PipeError> eval_pure_func(
    const ::klisp::CompiledFn &owner, const ::klisp::Func &fn, const std::vector<::klisp::Value> &args,
    const PipeLimits &limits, const std::shared_ptr<StreamBudgetState> &state) {
  if (state->total_fuel() > limits.max_total_fuel) {
    limits.cancel.cancel();
    return Result<::klisp::Value, PipeError>::err(
        PipeError::custom_message("pipe budget exceeded: max_total_fuel"));
  }
  auto ok = state->check_cancel(limits);
  if (!ok) {
    return Result<::klisp::Value, PipeError>::err(std::move(ok).error());
  }
  auto klimits = state->element_limits(limits);
  if (!klimits) {
    return Result<::klisp::Value, PipeError>::err(std::move(klimits).error());
  }
  auto outcome = owner.apply_func(fn, args, *klimits.value());
  auto charged = state->charge_fuel(outcome.fuel_used, limits);
  if (!charged) {
    return Result<::klisp::Value, PipeError>::err(std::move(charged).error());
  }
  if (!outcome.result) {
    return Result<::klisp::Value, PipeError>::err(
        klisp_error_to_pipe_error(outcome.result.error(), limits));
  }
  return Result<::klisp::Value, PipeError>::ok(std::move(outcome.result).value());
}

inline Task<Result<::klisp::Value, PipeError>> run_terminal_with_state(
    ::klisp::CompiledFn owner, ::klisp::PipeTerminal terminal,
    std::shared_ptr<const PipeRegistry> registry, PipeLimits limits,
    std::shared_ptr<StreamBudgetState> state);

inline Task<Result<::klisp::Value, PipeError>> eval_io_func(
    ::klisp::CompiledFn owner, ::klisp::Func fn, std::vector<::klisp::Value> args,
    std::shared_ptr<const PipeRegistry> registry, PipeLimits limits,
    std::shared_ptr<StreamBudgetState> state) {
  auto j_res = ::klisp::Journal::create();
  if (!j_res) {
    co_return Result<::klisp::Value, PipeError>::err(
        PipeError::custom_message(std::string(j_res.error().message())));
  }
  auto sub_journal = std::move(j_res).value();
  BudgetGuard journal_guard(state->resolved_budget(limits));
  std::uint64_t elem_fuel_spent = 0;

  for (;;) {
    if (state->total_fuel() > limits.max_total_fuel) {
      limits.cancel.cancel();
      co_return Result<::klisp::Value, PipeError>::err(
          PipeError::custom_message("pipe budget exceeded: max_total_fuel"));
    }
    auto ok = state->check_cancel(limits);
    if (!ok) {
      co_return Result<::klisp::Value, PipeError>::err(std::move(ok).error());
    }
    auto klimits = state->element_limits(limits);
    if (!klimits) {
      co_return Result<::klisp::Value, PipeError>::err(std::move(klimits).error());
    }
    auto outcome = owner.step_func(fn, args, sub_journal, *klimits.value(), elem_fuel_spent);
    elem_fuel_spent += outcome.fuel_used;
    auto charged = state->charge_fuel(outcome.fuel_used, limits);
    if (!charged) {
      co_return Result<::klisp::Value, PipeError>::err(std::move(charged).error());
    }
    if (!outcome.result) {
      co_return Result<::klisp::Value, PipeError>::err(
          klisp_error_to_pipe_error(outcome.result.error(), limits));
    }
    auto step = std::move(outcome.result).value();
    if (step.kind == ::klisp::StepKind::Done && step.value) {
      co_return Result<::klisp::Value, PipeError>::ok(std::move(*step.value));
    }
    if (step.kind == ::klisp::StepKind::Command && step.command) {
      const auto &cmd = step.command->command;
      auto handler = registry->find_command(cmd.name);
      if (!handler) {
        co_return Result<::klisp::Value, PipeError>::err(
            PipeError::custom_message("unregistered command `" + cmd.name + "` in pipe stage"));
      }
      auto cmd_res = co_await (*handler)(cmd.args);
      if (cmd_res) {
        std::size_t entry_bytes =
            cmd.name.size() + values_heap_bytes(cmd.args) + value_heap_bytes(cmd_res.value());
        auto jc = journal_guard.charge(entry_bytes, limits.cancel);
        if (!jc) {
          co_return Result<::klisp::Value, PipeError>::err(std::move(jc).error());
        }
        auto pushed = sub_journal.push(cmd.name, cmd.args, cmd_res.value());
        if (!pushed) {
          co_return Result<::klisp::Value, PipeError>::err(
              PipeError::custom_message(std::string(pushed.error().message())));
        }
      } else {
        std::size_t entry_bytes =
            cmd.name.size() + values_heap_bytes(cmd.args) + cmd_res.error().size();
        auto jc = journal_guard.charge(entry_bytes, limits.cancel);
        if (!jc) {
          co_return Result<::klisp::Value, PipeError>::err(std::move(jc).error());
        }
        auto pushed = sub_journal.push_error(cmd.name, cmd.args, cmd_res.error());
        if (!pushed) {
          co_return Result<::klisp::Value, PipeError>::err(
              PipeError::custom_message(std::string(pushed.error().message())));
        }
      }
      continue;
    }
    if (step.kind == ::klisp::StepKind::Pipe && step.pipe) {
      auto nested_res =
          co_await run_terminal_with_state(owner, step.pipe->terminal, registry, limits, state);
      if (nested_res) {
        auto jc = journal_guard.charge(value_heap_bytes(nested_res.value()), limits.cancel);
        if (!jc) {
          co_return Result<::klisp::Value, PipeError>::err(std::move(jc).error());
        }
        auto pushed = sub_journal.push_pipe(step.pipe->terminal, nested_res.value());
        if (!pushed) {
          co_return Result<::klisp::Value, PipeError>::err(
              PipeError::custom_message(std::string(pushed.error().message())));
        }
      } else {
        const auto *stage_fail = nested_res.error().downcast_ref<StageFailureError>();
        std::size_t entry_bytes = stage_fail != nullptr ? value_heap_bytes(stage_fail->value)
                                                        : nested_res.error().message().size();
        auto jc = journal_guard.charge(entry_bytes, limits.cancel);
        if (!jc) {
          co_return Result<::klisp::Value, PipeError>::err(std::move(jc).error());
        }
        ::klisp::result<void> pushed =
            stage_fail != nullptr
                ? sub_journal.push_pipe_failed(step.pipe->terminal, stage_fail->value)
                : sub_journal.push_pipe_error(step.pipe->terminal, nested_res.error().message());
        if (!pushed) {
          co_return Result<::klisp::Value, PipeError>::err(
              PipeError::custom_message(std::string(pushed.error().message())));
        }
      }
      continue;
    }
    co_return Result<::klisp::Value, PipeError>::err(
        PipeError::custom_message("unexpected klisp step result in pipe stage"));
  }
}

class FromListPull final : public PullOperator<::klisp::Value> {
 public:
  FromListPull(::klisp::Pipe kpipe, std::size_t len, PipeLimits limits,
               std::shared_ptr<StreamBudgetState> state)
      : kpipe_(std::move(kpipe)), len_(len), limits_(std::move(limits)), state_(std::move(state)) {}

  Task<Result<std::optional<std::vector<::klisp::Value>>, PipeError>> next_chunk() override {
    auto ok = state_->check_cancel(limits_);
    if (!ok) {
      co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::err(
          std::move(ok).error());
    }
    if (pos_ >= len_) {
      co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::ok(std::nullopt);
    }
    std::size_t take_n = std::min<std::size_t>(64, len_ - pos_);
    std::vector<::klisp::Value> chunk;
    chunk.reserve(take_n);
    for (std::size_t i = 0; i < take_n; ++i) {
      auto ch = state_->charge_element(limits_);
      if (!ch) {
        co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::err(
            std::move(ch).error());
      }
      auto item = kpipe_.head_list_item(pos_++);
      if (!item) {
        co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::err(
            PipeError::custom_message(std::string(item.error().message())));
      }
      chunk.push_back(std::move(item).value());
    }
    co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::ok(std::move(chunk));
  }

 private:
  ::klisp::Pipe kpipe_;
  std::size_t len_;
  std::size_t pos_ = 0;
  PipeLimits limits_;
  std::shared_ptr<StreamBudgetState> state_;
};

class IteratePull final : public PullOperator<::klisp::Value> {
 public:
  IteratePull(::klisp::CompiledFn owner, std::shared_ptr<const PipeRegistry> registry,
              ::klisp::Value init, ::klisp::Func step, bool effectful, PipeLimits limits,
              std::shared_ptr<StreamBudgetState> state)
      : owner_(std::move(owner)),
        registry_(std::move(registry)),
        current_(std::move(init)),
        step_(std::move(step)),
        effectful_(effectful),
        limits_(std::move(limits)),
        state_(std::move(state)),
        guard_(state_->resolved_budget(limits_)) {}

  Task<Result<std::optional<std::vector<::klisp::Value>>, PipeError>> next_chunk() override {
    auto ok = state_->check_cancel(limits_);
    if (!ok) {
      co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::err(
          std::move(ok).error());
    }
    if (!current_.has_value()) {
      guard_.release_all();
      co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::ok(std::nullopt);
    }
    auto ch = state_->charge_element(limits_);
    if (!ch) {
      co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::err(
          std::move(ch).error());
    }
    if (!emitted_first_) {
      emitted_first_ = true;
      auto bc = guard_.set_bytes(value_heap_bytes(*current_), limits_.cancel);
      if (!bc) {
        co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::err(
            std::move(bc).error());
      }
      co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::ok(
          std::vector<::klisp::Value>{*current_});
    }
    ::klisp::Value cur = std::move(*current_);
    current_.reset();
    auto next = effectful_
                    ? co_await eval_io_func(owner_, step_, {std::move(cur)}, registry_, limits_,
                                            state_)
                    : eval_pure_func(owner_, step_, {std::move(cur)}, limits_, state_);
    if (!next) {
      guard_.release_all();
      co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::err(
          std::move(next).error());
    }
    ::klisp::Value out = next.value();
    auto bc = guard_.set_bytes(value_heap_bytes(out), limits_.cancel);
    if (!bc) {
      co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::err(
          std::move(bc).error());
    }
    current_.emplace(std::move(next).value());
    co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::ok(
        std::vector<::klisp::Value>{std::move(out)});
  }

 private:
  ::klisp::CompiledFn owner_;
  std::shared_ptr<const PipeRegistry> registry_;
  std::optional<::klisp::Value> current_;
  ::klisp::Func step_;
  bool effectful_;
  bool emitted_first_ = false;
  PipeLimits limits_;
  std::shared_ptr<StreamBudgetState> state_;
  BudgetGuard guard_;
};

class UnfoldPull final : public PullOperator<::klisp::Value> {
 public:
  UnfoldPull(::klisp::CompiledFn owner, std::shared_ptr<const PipeRegistry> registry,
             ::klisp::Value seed, ::klisp::Func step, bool effectful, PipeLimits limits,
             std::shared_ptr<StreamBudgetState> state)
      : owner_(std::move(owner)),
        registry_(std::move(registry)),
        seed_(std::move(seed)),
        step_(std::move(step)),
        effectful_(effectful),
        limits_(std::move(limits)),
        state_(std::move(state)),
        guard_(state_->resolved_budget(limits_)) {}

  Task<Result<std::optional<std::vector<::klisp::Value>>, PipeError>> next_chunk() override {
    auto ok = state_->check_cancel(limits_);
    if (!ok) {
      co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::err(
          std::move(ok).error());
    }
    if (!seed_.has_value()) {
      guard_.release_all();
      co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::ok(std::nullopt);
    }
    ::klisp::Value cur = std::move(*seed_);
    seed_.reset();

    std::size_t cap = effectful_ ? 1 : 64;
    std::vector<::klisp::Value> chunk;
    chunk.reserve(cap);
    bool ended = false;

    for (std::size_t i = 0; i < cap; ++i) {
      auto out = effectful_
                     ? co_await eval_io_func(owner_, step_, {cur}, registry_, limits_, state_)
                     : eval_pure_func(owner_, step_, {cur}, limits_, state_);
      if (!out) {
        guard_.release_all();
        co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::err(
            std::move(out).error());
      }
      auto is_some = out.value().is_some();
      if (!is_some) {
        guard_.release_all();
        co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::err(
            PipeError::custom_message("pipe/unfold step must return option"));
      }
      if (!is_some.value()) {
        ended = true;
        break;
      }
      auto pair = out.value().some_value();
      if (!pair) {
        guard_.release_all();
        co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::err(
            PipeError::custom_message("pipe/unfold step missing tuple"));
      }
      auto item0 = pair.value().item(0);
      auto item1 = pair.value().item(1);
      if (!item0 || !item1) {
        guard_.release_all();
        co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::err(
            PipeError::custom_message("pipe/unfold step must return 2-tuple"));
      }
      auto ch = state_->charge_element(limits_);
      if (!ch) {
        guard_.release_all();
        co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::err(
            std::move(ch).error());
      }
      chunk.push_back(std::move(item0).value());
      cur = std::move(item1).value();
    }
    if (!ended) {
      auto bc = guard_.set_bytes(value_heap_bytes(cur), limits_.cancel);
      if (!bc) {
        co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::err(
            std::move(bc).error());
      }
      seed_.emplace(std::move(cur));
    } else {
      guard_.release_all();
    }
    if (chunk.empty()) {
      co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::ok(std::nullopt);
    }
    co_return Result<std::optional<std::vector<::klisp::Value>>, PipeError>::ok(std::move(chunk));
  }

 private:
  ::klisp::CompiledFn owner_;
  std::shared_ptr<const PipeRegistry> registry_;
  std::optional<::klisp::Value> seed_;
  ::klisp::Func step_;
  bool effectful_;
  PipeLimits limits_;
  std::shared_ptr<StreamBudgetState> state_;
  BudgetGuard guard_;
};

inline std::shared_ptr<MemoryContext> make_memory_context(std::shared_ptr<MemoryBudget> budget) {
  auto ctx = std::make_shared<MemoryContext>(std::move(budget));
  ctx->with_sizer<::klisp::Value>([](const ::klisp::Value &v) {
    auto bytes = v.heap_bytes();
    return bytes ? bytes.value() : sizeof(::klisp::Value);
  });
  ctx->with_vec_sizer<::klisp::Value>();
  ctx->with_pair_sizer<::klisp::Value, ::klisp::Value>();
  return ctx;
}

inline std::optional<FusedStep> try_fusable_stage(const ::klisp::CompiledFn &owner,
                                                  const ::klisp::Pipe &kpipe, std::size_t idx) {
  auto kind = kpipe.stage_kind(idx);
  FusedStepKind fkind;
  if (kind == ::klisp::PipeStageKind::Map) {
    fkind = FusedStepKind::Map;
  } else if (kind == ::klisp::PipeStageKind::Filter) {
    fkind = FusedStepKind::Filter;
  } else if (kind == ::klisp::PipeStageKind::FilterMap) {
    fkind = FusedStepKind::FilterMap;
  } else {
    return std::nullopt;
  }
  auto fn = kpipe.stage_func(idx);
  if (!fn) {
    return std::nullopt;
  }
  auto eff = owner.func_has_effects(fn.value());
  if (eff && eff.value()) {
    return std::nullopt;
  }
  return FusedStep{fkind, std::move(fn).value()};
}

inline Result<std::optional<::klisp::Value>, PipeError> apply_fused_run(
    const FusedRun &run, ::klisp::Value elem, const ::klisp::CompiledFn &owner,
    const PipeLimits &limits, const std::shared_ptr<StreamBudgetState> &state) {
  std::vector<const FusedSegment *> segments;
  for (const FusedRun *cur = &run; cur != nullptr; cur = cur->earlier.get()) {
    segments.push_back(&cur->last);
  }
  ::klisp::Value current = std::move(elem);
  for (std::size_t si = segments.size(); si > 0; --si) {
    const FusedSegment &seg = *segments[si - 1];
    for (std::size_t i = 0; i < seg.len; ++i) {
      const FusedStep &step = (*seg.steps)[i];
      if (step.kind == FusedStepKind::Map) {
        auto out = eval_pure_func(owner, step.func, {std::move(current)}, limits, state);
        if (!out) {
          return Result<std::optional<::klisp::Value>, PipeError>::err(std::move(out).error());
        }
        current = std::move(out).value();
      } else if (step.kind == FusedStepKind::Filter) {
        auto out = eval_pure_func(owner, step.func, {current}, limits, state);
        if (!out) {
          return Result<std::optional<::klisp::Value>, PipeError>::err(std::move(out).error());
        }
        auto b = out.value().as_bool();
        if (!b) {
          return Result<std::optional<::klisp::Value>, PipeError>::err(
              PipeError::custom_message(std::string(b.error().message())));
        }
        if (!b.value()) {
          return Result<std::optional<::klisp::Value>, PipeError>::ok(std::nullopt);
        }
      } else {
        auto out = eval_pure_func(owner, step.func, {std::move(current)}, limits, state);
        if (!out) {
          return Result<std::optional<::klisp::Value>, PipeError>::err(std::move(out).error());
        }
        auto is_some = out.value().is_some();
        if (!is_some) {
          return Result<std::optional<::klisp::Value>, PipeError>::err(
              PipeError::custom_message(std::string(is_some.error().message())));
        }
        if (!is_some.value()) {
          return Result<std::optional<::klisp::Value>, PipeError>::ok(std::nullopt);
        }
        auto inner = out.value().some_value();
        if (!inner) {
          return Result<std::optional<::klisp::Value>, PipeError>::err(
              PipeError::custom_message(std::string(inner.error().message())));
        }
        current = std::move(inner).value();
      }
    }
  }
  return Result<std::optional<::klisp::Value>, PipeError>::ok(std::move(current));
}

inline Result<std::vector<LoweredOp>, PipeError> plan_ops_internal(
    const ::klisp::CompiledFn &owner, const ::klisp::Pipe &kpipe, PrefixCache *cache) {
  auto stage_count_res = kpipe.stage_count();
  if (!stage_count_res) {
    return Result<std::vector<LoweredOp>, PipeError>::err(
        PipeError::custom_message(std::string(stage_count_res.error().message())));
  }
  std::size_t n = stage_count_res.value();
  std::shared_ptr<const OpListNode> op_tail;
  std::size_t start_idx = 0;

  if (cache != nullptr && n > 0) {
    for (std::size_t idx = n; idx > 0; --idx) {
      auto pid = kpipe.stage_prefix_id(idx - 1);
      if (pid) {
        if (auto entry = cache->find(pid.value())) {
          op_tail = std::move(entry);
          start_idx = idx;
          break;
        }
      }
    }
  }

  std::shared_ptr<FusedRun> inherited;
  if (op_tail && op_tail->op.is_fused()) {
    inherited = op_tail->op.fused_run;
    op_tail = op_tail->prev;
  }

  std::vector<FusedStep> pending_steps;
  std::vector<std::uint64_t> pending_pids;
  bool inserted_any = false;

  auto flush_run = [&]() {
    if (pending_steps.empty()) {
      if (inherited) {
        op_tail = std::make_shared<OpListNode>(LoweredOp::fused(std::move(inherited)),
                                               std::move(op_tail));
      }
      return;
    }
    auto shared_steps = std::make_shared<const std::vector<FusedStep>>(std::move(pending_steps));
    pending_steps.clear();
    if (cache != nullptr) {
      for (std::size_t k = 0; k < pending_pids.size(); ++k) {
        if (pending_pids[k] != 0) {
          auto prefix_run =
              std::make_shared<FusedRun>(FusedSegment{shared_steps, k + 1}, inherited);
          auto snap = std::make_shared<OpListNode>(LoweredOp::fused(std::move(prefix_run)),
                                                   op_tail);
          cache->insert(pending_pids[k], std::move(snap));
          inserted_any = true;
        }
      }
    }
    pending_pids.clear();
    auto full_run = std::make_shared<FusedRun>(
        FusedSegment{shared_steps, shared_steps->size()}, std::move(inherited));
    op_tail =
        std::make_shared<OpListNode>(LoweredOp::fused(std::move(full_run)), std::move(op_tail));
  };

  for (std::size_t s = start_idx; s < n; ++s) {
    auto fusable = try_fusable_stage(owner, kpipe, s);
    if (fusable.has_value()) {
      pending_steps.push_back(std::move(*fusable));
      auto pid = kpipe.stage_prefix_id(s);
      pending_pids.push_back(pid ? pid.value() : 0);
    } else {
      flush_run();
      op_tail = std::make_shared<OpListNode>(LoweredOp::stage(s), std::move(op_tail));
      if (cache != nullptr) {
        auto pid = kpipe.stage_prefix_id(s);
        if (pid) {
          cache->insert(pid.value(), op_tail);
          inserted_any = true;
        }
      }
    }
  }
  flush_run();

  if (cache != nullptr && inserted_any) {
    cache->retain_pipe(kpipe);
  }

  std::vector<LoweredOp> ops;
  for (const OpListNode *cur = op_tail.get(); cur != nullptr; cur = cur->prev.get()) {
    ops.push_back(cur->op);
  }
  std::reverse(ops.begin(), ops.end());
  return Result<std::vector<LoweredOp>, PipeError>::ok(std::move(ops));
}

inline Result<Pipe<::klisp::Value>, PipeError> lower_pipe_with_state(
    const ::klisp::CompiledFn &owner, const ::klisp::Pipe &kpipe,
    const std::shared_ptr<const PipeRegistry> &registry, const PipeLimits &limits,
    const std::shared_ptr<StreamBudgetState> &state, PrefixCache *cache = nullptr);

inline Result<Pipe<::klisp::Value>, PipeError> lower_leaf_head(
    const ::klisp::CompiledFn &owner, const ::klisp::Pipe &kpipe,
    const std::shared_ptr<const PipeRegistry> &registry, const PipeLimits &limits,
    const std::shared_ptr<StreamBudgetState> &state) {
  switch (kpipe.head_kind()) {
    case ::klisp::PipeHeadKind::Empty:
      return Result<Pipe<::klisp::Value>, PipeError>::ok(Pipe<::klisp::Value>::empty());
    case ::klisp::PipeHeadKind::Once: {
      auto val = kpipe.head_value();
      if (!val) {
        return Result<Pipe<::klisp::Value>, PipeError>::err(
            PipeError::custom_message(std::string(val.error().message())));
      }
      return Result<Pipe<::klisp::Value>, PipeError>::ok(
          Pipe<::klisp::Value>::once(std::move(val).value())
              .try_map([limits, state](::klisp::Value v) -> Result<::klisp::Value, PipeError> {
                auto ch = state->charge_element(limits);
                if (!ch) {
                  return Result<::klisp::Value, PipeError>::err(std::move(ch).error());
                }
                return Result<::klisp::Value, PipeError>::ok(std::move(v));
              }));
    }
    case ::klisp::PipeHeadKind::FromList: {
      auto len = kpipe.head_list_length();
      if (!len) {
        return Result<Pipe<::klisp::Value>, PipeError>::err(
            PipeError::custom_message(std::string(len.error().message())));
      }
      std::size_t total = len.value();
      return Result<Pipe<::klisp::Value>, PipeError>::ok(
          Pipe<::klisp::Value>::from_pull([kpipe, total, limits, state]() {
            return std::make_unique<FromListPull>(kpipe, total, limits, state);
          }));
    }
    case ::klisp::PipeHeadKind::Iterate: {
      auto init = kpipe.head_value();
      auto step = kpipe.head_func();
      if (!init || !step) {
        return Result<Pipe<::klisp::Value>, PipeError>::err(
            PipeError::custom_message("invalid pipe/iterate head"));
      }
      auto eff = owner.func_has_effects(step.value());
      bool is_eff = eff ? eff.value() : false;
      auto init_val = std::move(init).value();
      auto step_fn = std::move(step).value();
      return Result<Pipe<::klisp::Value>, PipeError>::ok(Pipe<::klisp::Value>::from_pull(
          [owner, registry, init_val, step_fn, is_eff, limits, state]() {
            return std::make_unique<IteratePull>(owner, registry, init_val, step_fn, is_eff, limits,
                                                 state);
          }));
    }
    case ::klisp::PipeHeadKind::Unfold: {
      auto seed = kpipe.head_value();
      auto step = kpipe.head_func();
      if (!seed || !step) {
        return Result<Pipe<::klisp::Value>, PipeError>::err(
            PipeError::custom_message("invalid pipe/unfold head"));
      }
      auto eff = owner.func_has_effects(step.value());
      bool is_eff = eff ? eff.value() : false;
      auto seed_val = std::move(seed).value();
      auto step_fn = std::move(step).value();
      return Result<Pipe<::klisp::Value>, PipeError>::ok(Pipe<::klisp::Value>::from_pull(
          [owner, registry, seed_val, step_fn, is_eff, limits, state]() {
            return std::make_unique<UnfoldPull>(owner, registry, seed_val, step_fn, is_eff, limits,
                                                state);
          }));
    }
    case ::klisp::PipeHeadKind::Source: {
      auto name = kpipe.head_source_name();
      auto argc = kpipe.head_source_arg_count();
      if (!name || !argc) {
        return Result<Pipe<::klisp::Value>, PipeError>::err(
            PipeError::custom_message("invalid pipe source head"));
      }
      auto factory = registry->find_source(name.value());
      if (!factory) {
        return Result<Pipe<::klisp::Value>, PipeError>::err(
            PipeError::custom_message("unregistered pipe source `" + std::string(name.value()) + "`"));
      }
      std::vector<::klisp::Value> args;
      args.reserve(argc.value());
      for (std::size_t i = 0; i < argc.value(); ++i) {
        auto arg = kpipe.head_source_arg(i);
        if (!arg) {
          return Result<Pipe<::klisp::Value>, PipeError>::err(
              PipeError::custom_message(std::string(arg.error().message())));
        }
        args.push_back(std::move(arg).value());
      }
      auto src = (*factory)(args);
      if (!src) {
        return Result<Pipe<::klisp::Value>, PipeError>::err(std::move(src).error());
      }
      return Result<Pipe<::klisp::Value>, PipeError>::ok(std::move(src).value().try_map(
          [limits, state](::klisp::Value v) -> Result<::klisp::Value, PipeError> {
            auto ch = state->charge_element(limits);
            if (!ch) {
              return Result<::klisp::Value, PipeError>::err(std::move(ch).error());
            }
            return Result<::klisp::Value, PipeError>::ok(std::move(v));
          }));
    }
    default:
      return Result<Pipe<::klisp::Value>, PipeError>::err(
          PipeError::custom_message("unsupported klisp pipe head kind"));
  }
}

inline Result<Pipe<::klisp::Value>, PipeError> apply_stages_to_stream(
    const ::klisp::CompiledFn &owner, const ::klisp::Pipe &kpipe, Pipe<::klisp::Value> stream,
    const std::shared_ptr<const PipeRegistry> &registry, const PipeLimits &limits,
    const std::shared_ptr<StreamBudgetState> &state, PrefixCache *cache) {
  auto planned = plan_ops_internal(owner, kpipe, cache);
  if (!planned) {
    return Result<Pipe<::klisp::Value>, PipeError>::err(std::move(planned).error());
  }

  for (const auto &op : planned.value()) {
    if (op.is_fused()) {
      auto run = op.fused_run;
      stream = stream.try_filter_map(
          [owner, run, limits, state](::klisp::Value item)
              -> Result<std::optional<::klisp::Value>, PipeError> {
            return apply_fused_run(*run, std::move(item), owner, limits, state);
          });
      continue;
    }
    std::size_t s = op.stage_index;
    switch (kpipe.stage_kind(s)) {
      case ::klisp::PipeStageKind::Map: {
        auto fn = kpipe.stage_func(s);
        if (!fn) {
          return Result<Pipe<::klisp::Value>, PipeError>::err(
              PipeError::custom_message(std::string(fn.error().message())));
        }
        auto f = std::move(fn).value();
        auto eff = owner.func_has_effects(f);
        if (eff && eff.value()) {
          stream = stream.eval_map(
              [owner, f, registry, limits, state](::klisp::Value item)
                  -> Task<Result<::klisp::Value, PipeError>> {
                return eval_io_func(owner, f, {std::move(item)}, registry, limits, state);
              });
        } else {
          stream = stream.try_map(
              [owner, f, limits, state](::klisp::Value item) -> Result<::klisp::Value, PipeError> {
                return eval_pure_func(owner, f, {std::move(item)}, limits, state);
              });
        }
        break;
      }
      case ::klisp::PipeStageKind::Filter: {
        auto fn = kpipe.stage_func(s);
        if (!fn) {
          return Result<Pipe<::klisp::Value>, PipeError>::err(
              PipeError::custom_message(std::string(fn.error().message())));
        }
        auto f = std::move(fn).value();
        auto eff = owner.func_has_effects(f);
        if (eff && eff.value()) {
          stream = stream.eval_filter(
              [owner, f, registry, limits, state](const ::klisp::Value &item)
                  -> Task<Result<bool, PipeError>> {
                return [](::klisp::CompiledFn ow, ::klisp::Func func, ::klisp::Value val,
                          std::shared_ptr<const PipeRegistry> reg, PipeLimits lim,
                          std::shared_ptr<StreamBudgetState> st) -> Task<Result<bool, PipeError>> {
                  auto out = co_await eval_io_func(ow, func, {std::move(val)}, reg, lim, st);
                  if (!out) {
                    co_return Result<bool, PipeError>::err(std::move(out).error());
                  }
                  auto b = out.value().as_bool();
                  if (!b) {
                    co_return Result<bool, PipeError>::err(
                        PipeError::custom_message(std::string(b.error().message())));
                  }
                  co_return Result<bool, PipeError>::ok(b.value());
                }(owner, f, item, registry, limits, state);
              });
        } else {
          stream = stream.try_filter_map(
              [owner, f, limits, state](::klisp::Value item)
                  -> Result<std::optional<::klisp::Value>, PipeError> {
                auto out = eval_pure_func(owner, f, {item}, limits, state);
                if (!out) {
                  return Result<std::optional<::klisp::Value>, PipeError>::err(
                      std::move(out).error());
                }
                auto b = out.value().as_bool();
                if (!b) {
                  return Result<std::optional<::klisp::Value>, PipeError>::err(
                      PipeError::custom_message(std::string(b.error().message())));
                }
                if (b.value()) {
                  return Result<std::optional<::klisp::Value>, PipeError>::ok(std::move(item));
                }
                return Result<std::optional<::klisp::Value>, PipeError>::ok(std::nullopt);
              });
        }
        break;
      }
      case ::klisp::PipeStageKind::FilterMap: {
        auto fn = kpipe.stage_func(s);
        if (!fn) {
          return Result<Pipe<::klisp::Value>, PipeError>::err(
              PipeError::custom_message(std::string(fn.error().message())));
        }
        auto f = std::move(fn).value();
        auto eff = owner.func_has_effects(f);
        if (eff && eff.value()) {
          stream = stream.eval_filter_map(
              [owner, f, registry, limits, state](::klisp::Value item)
                  -> Task<Result<std::optional<::klisp::Value>, PipeError>> {
                return [](::klisp::CompiledFn ow, ::klisp::Func func, ::klisp::Value val,
                          std::shared_ptr<const PipeRegistry> reg, PipeLimits lim,
                          std::shared_ptr<StreamBudgetState> st)
                           -> Task<Result<std::optional<::klisp::Value>, PipeError>> {
                  auto out = co_await eval_io_func(ow, func, {std::move(val)}, reg, lim, st);
                  if (!out) {
                    co_return Result<std::optional<::klisp::Value>, PipeError>::err(
                        std::move(out).error());
                  }
                  auto is_some = out.value().is_some();
                  if (!is_some) {
                    co_return Result<std::optional<::klisp::Value>, PipeError>::err(
                        PipeError::custom_message(std::string(is_some.error().message())));
                  }
                  if (!is_some.value()) {
                    co_return Result<std::optional<::klisp::Value>, PipeError>::ok(std::nullopt);
                  }
                  auto inner = out.value().some_value();
                  if (!inner) {
                    co_return Result<std::optional<::klisp::Value>, PipeError>::err(
                        PipeError::custom_message(std::string(inner.error().message())));
                  }
                  co_return Result<std::optional<::klisp::Value>, PipeError>::ok(
                      std::move(inner).value());
                }(owner, f, std::move(item), registry, limits, state);
              });
        } else {
          stream = stream.try_filter_map(
              [owner, f, limits, state](::klisp::Value item)
                  -> Result<std::optional<::klisp::Value>, PipeError> {
                auto out = eval_pure_func(owner, f, {std::move(item)}, limits, state);
                if (!out) {
                  return Result<std::optional<::klisp::Value>, PipeError>::err(
                      std::move(out).error());
                }
                auto is_some = out.value().is_some();
                if (!is_some) {
                  return Result<std::optional<::klisp::Value>, PipeError>::err(
                      PipeError::custom_message(std::string(is_some.error().message())));
                }
                if (!is_some.value()) {
                  return Result<std::optional<::klisp::Value>, PipeError>::ok(std::nullopt);
                }
                auto inner = out.value().some_value();
                if (!inner) {
                  return Result<std::optional<::klisp::Value>, PipeError>::err(
                      PipeError::custom_message(std::string(inner.error().message())));
                }
                return Result<std::optional<::klisp::Value>, PipeError>::ok(
                    std::move(inner).value());
              });
        }
        break;
      }
      case ::klisp::PipeStageKind::FlatMap: {
        auto fn = kpipe.stage_func(s);
        if (!fn) {
          return Result<Pipe<::klisp::Value>, PipeError>::err(
              PipeError::custom_message(std::string(fn.error().message())));
        }
        auto f = std::move(fn).value();
        auto eff = owner.func_has_effects(f);
        bool is_eff = eff ? eff.value() : false;
        stream = stream.eval_flat_map(
            [owner, f, is_eff, registry, limits, state](::klisp::Value item)
                -> Task<Result<Pipe<::klisp::Value>, PipeError>> {
              return [](::klisp::CompiledFn ow, ::klisp::Func func, bool effectful, ::klisp::Value val,
                        std::shared_ptr<const PipeRegistry> reg, PipeLimits lim,
                        std::shared_ptr<StreamBudgetState> st)
                         -> Task<Result<Pipe<::klisp::Value>, PipeError>> {
                auto out = effectful
                               ? co_await eval_io_func(ow, func, {std::move(val)}, reg, lim, st)
                               : eval_pure_func(ow, func, {std::move(val)}, lim, st);
                if (!out) {
                  co_return Result<Pipe<::klisp::Value>, PipeError>::err(std::move(out).error());
                }
                auto sub_kpipe = out.value().as_pipe();
                if (!sub_kpipe) {
                  co_return Result<Pipe<::klisp::Value>, PipeError>::err(
                      PipeError::custom_message(std::string(sub_kpipe.error().message())));
                }
                co_return lower_pipe_with_state(ow, sub_kpipe.value(), reg, lim, st);
              }(owner, f, is_eff, std::move(item), registry, limits, state);
            });
        break;
      }
      case ::klisp::PipeStageKind::Scan: {
        auto init = kpipe.stage_init(s);
        auto fn = kpipe.stage_func(s);
        if (!init || !fn) {
          return Result<Pipe<::klisp::Value>, PipeError>::err(
              PipeError::custom_message("invalid pipe/scan stage"));
        }
        auto f = std::move(fn).value();
        auto eff = owner.func_has_effects(f);
        bool is_eff = eff ? eff.value() : false;
        auto scan_state =
            std::make_shared<ScanState>(std::move(init).value(), state->resolved_budget(limits));
        stream = stream.eval_scan(
            std::move(scan_state),
            [owner, f, is_eff, registry, limits, state](std::shared_ptr<ScanState> st_acc,
                                                        ::klisp::Value item)
                -> Task<Result<std::pair<std::shared_ptr<ScanState>, ::klisp::Value>, PipeError>> {
              return [](::klisp::CompiledFn ow, ::klisp::Func func, bool effectful,
                        std::shared_ptr<ScanState> acc_box, ::klisp::Value v,
                        std::shared_ptr<const PipeRegistry> reg, PipeLimits lim,
                        std::shared_ptr<StreamBudgetState> st)
                         -> Task<Result<std::pair<std::shared_ptr<ScanState>, ::klisp::Value>,
                                        PipeError>> {
                if (!acc_box->charged_init) {
                  acc_box->charged_init = true;
                  auto bc = acc_box->guard.set_bytes(value_heap_bytes(acc_box->acc), lim.cancel);
                  if (!bc) {
                    co_return Result<std::pair<std::shared_ptr<ScanState>, ::klisp::Value>,
                                     PipeError>::err(std::move(bc).error());
                  }
                }
                auto out =
                    effectful
                        ? co_await eval_io_func(ow, func, {acc_box->acc, std::move(v)}, reg, lim,
                                                st)
                        : eval_pure_func(ow, func, {acc_box->acc, std::move(v)}, lim, st);
                if (!out) {
                  acc_box->guard.release_all();
                  co_return Result<std::pair<std::shared_ptr<ScanState>, ::klisp::Value>,
                                   PipeError>::err(std::move(out).error());
                }
                ::klisp::Value next = std::move(out).value();
                auto bc = acc_box->guard.set_bytes(value_heap_bytes(next), lim.cancel);
                if (!bc) {
                  co_return Result<std::pair<std::shared_ptr<ScanState>, ::klisp::Value>,
                                   PipeError>::err(std::move(bc).error());
                }
                acc_box->acc = next;
                co_return Result<std::pair<std::shared_ptr<ScanState>, ::klisp::Value>,
                                 PipeError>::ok(std::make_pair(std::move(acc_box), std::move(next)));
              }(owner, f, is_eff, std::move(st_acc), std::move(item), registry, limits, state);
            });
        break;
      }
      case ::klisp::PipeStageKind::Take: {
        auto n = kpipe.stage_int(s);
        if (!n) {
          return Result<Pipe<::klisp::Value>, PipeError>::err(
              PipeError::custom_message(std::string(n.error().message())));
        }
        stream = stream.take(n.value() <= 0 ? 0 : static_cast<std::size_t>(n.value()));
        break;
      }
      case ::klisp::PipeStageKind::Drop: {
        auto n = kpipe.stage_int(s);
        if (!n) {
          return Result<Pipe<::klisp::Value>, PipeError>::err(
              PipeError::custom_message(std::string(n.error().message())));
        }
        stream = stream.drop(n.value() <= 0 ? 0 : static_cast<std::size_t>(n.value()));
        break;
      }
      case ::klisp::PipeStageKind::TakeWhile: {
        auto fn = kpipe.stage_func(s);
        if (!fn) {
          return Result<Pipe<::klisp::Value>, PipeError>::err(
              PipeError::custom_message(std::string(fn.error().message())));
        }
        auto f = std::move(fn).value();
        auto eff = owner.func_has_effects(f);
        bool is_eff = eff ? eff.value() : false;
        stream = stream.eval_take_while(
            [owner, f, is_eff, registry, limits, state](const ::klisp::Value &item)
                -> Task<Result<bool, PipeError>> {
              return [](::klisp::CompiledFn ow, ::klisp::Func func, bool effectful, ::klisp::Value val,
                        std::shared_ptr<const PipeRegistry> reg, PipeLimits lim,
                        std::shared_ptr<StreamBudgetState> st) -> Task<Result<bool, PipeError>> {
                auto out = effectful
                               ? co_await eval_io_func(ow, func, {std::move(val)}, reg, lim, st)
                               : eval_pure_func(ow, func, {std::move(val)}, lim, st);
                if (!out) {
                  co_return Result<bool, PipeError>::err(std::move(out).error());
                }
                auto b = out.value().as_bool();
                if (!b) {
                  co_return Result<bool, PipeError>::err(
                      PipeError::custom_message(std::string(b.error().message())));
                }
                co_return Result<bool, PipeError>::ok(b.value());
              }(owner, f, is_eff, item, registry, limits, state);
            });
        break;
      }
      case ::klisp::PipeStageKind::Chunks: {
        auto n = kpipe.stage_int(s);
        if (!n) {
          return Result<Pipe<::klisp::Value>, PipeError>::err(
              PipeError::custom_message(std::string(n.error().message())));
        }
        std::size_t sz = n.value() <= 0 ? 1 : static_cast<std::size_t>(n.value());
        stream = stream.chunks(sz).try_map(
            [](std::vector<::klisp::Value> batch) -> Result<::klisp::Value, PipeError> {
              auto list = ::klisp::Value::list(batch);
              if (!list) {
                return Result<::klisp::Value, PipeError>::err(
                    PipeError::custom_message(std::string(list.error().message())));
              }
              return Result<::klisp::Value, PipeError>::ok(std::move(list).value());
            });
        break;
      }
      case ::klisp::PipeStageKind::Enumerate: {
        stream = stream.enumerate().try_map(
            [](std::pair<std::size_t, ::klisp::Value> p) -> Result<::klisp::Value, PipeError> {
              auto idx = ::klisp::Value::integer(static_cast<std::int64_t>(p.first));
              if (!idx) {
                return Result<::klisp::Value, PipeError>::err(
                    PipeError::custom_message(std::string(idx.error().message())));
              }
              auto tup = ::klisp::Value::tuple({std::move(idx).value(), std::move(p.second)});
              if (!tup) {
                return Result<::klisp::Value, PipeError>::err(
                    PipeError::custom_message(std::string(tup.error().message())));
              }
              return Result<::klisp::Value, PipeError>::ok(std::move(tup).value());
            });
        break;
      }
      case ::klisp::PipeStageKind::ChunksTimeout: {
        auto n = kpipe.stage_int(s);
        auto ms = kpipe.stage_timeout_ms(s);
        if (!n || !ms) {
          return Result<Pipe<::klisp::Value>, PipeError>::err(
              PipeError::custom_message("invalid pipe/chunks-timeout stage"));
        }
        std::size_t sz = n.value() <= 0 ? 1 : static_cast<std::size_t>(n.value());
        auto dur = std::chrono::milliseconds(ms.value() < 0 ? 0 : ms.value());
        stream = stream.chunks_timeout(sz, dur).try_map(
            [](std::vector<::klisp::Value> batch) -> Result<::klisp::Value, PipeError> {
              auto list = ::klisp::Value::list(batch);
              if (!list) {
                return Result<::klisp::Value, PipeError>::err(
                    PipeError::custom_message(std::string(list.error().message())));
              }
              return Result<::klisp::Value, PipeError>::ok(std::move(list).value());
            });
        break;
      }
      case ::klisp::PipeStageKind::Throttle: {
        auto ms = kpipe.stage_int(s);
        if (!ms) {
          return Result<Pipe<::klisp::Value>, PipeError>::err(
              PipeError::custom_message(std::string(ms.error().message())));
        }
        stream = stream.throttle(std::chrono::milliseconds(ms.value() < 0 ? 0 : ms.value()));
        break;
      }
      case ::klisp::PipeStageKind::Debounce: {
        auto ms = kpipe.stage_int(s);
        if (!ms) {
          return Result<Pipe<::klisp::Value>, PipeError>::err(
              PipeError::custom_message(std::string(ms.error().message())));
        }
        stream = stream.debounce(std::chrono::milliseconds(ms.value() < 0 ? 0 : ms.value()));
        break;
      }
      case ::klisp::PipeStageKind::Timeout: {
        auto ms = kpipe.stage_int(s);
        if (!ms) {
          return Result<Pipe<::klisp::Value>, PipeError>::err(
              PipeError::custom_message(std::string(ms.error().message())));
        }
        stream = stream.timeout(std::chrono::milliseconds(ms.value() < 0 ? 0 : ms.value()));
        break;
      }
      case ::klisp::PipeStageKind::DelayBy: {
        auto ms = kpipe.stage_int(s);
        if (!ms) {
          return Result<Pipe<::klisp::Value>, PipeError>::err(
              PipeError::custom_message(std::string(ms.error().message())));
        }
        stream = stream.delay_by(std::chrono::milliseconds(ms.value() < 0 ? 0 : ms.value()));
        break;
      }
      default:
        return Result<Pipe<::klisp::Value>, PipeError>::err(
            PipeError::custom_message("unsupported klisp pipe stage kind"));
    }
  }

  return Result<Pipe<::klisp::Value>, PipeError>::ok(std::move(stream));
}

inline Result<Pipe<::klisp::Value>, PipeError> lower_pipe_with_state(
    const ::klisp::CompiledFn &owner, const ::klisp::Pipe &root_pipe,
    const std::shared_ptr<const PipeRegistry> &registry, const PipeLimits &limits,
    const std::shared_ptr<StreamBudgetState> &state, PrefixCache *cache) {
  auto ok = state->check_cancel(limits);
  if (!ok) {
    return Result<Pipe<::klisp::Value>, PipeError>::err(std::move(ok).error());
  }
  auto cap_ok = root_pipe.check_operator_limit(limits.max_pipe_operators);
  if (!cap_ok) {
    return Result<Pipe<::klisp::Value>, PipeError>::err(
        PipeError::custom_message(std::string(cap_ok.error().message())));
  }

  struct LowerFrame {
    ::klisp::Pipe kpipe;
    bool expanded = false;
    std::size_t child_count = 0;
  };

  std::vector<LowerFrame> work;
  work.push_back(LowerFrame{root_pipe, false, 0});
  std::vector<Pipe<::klisp::Value>> results;

  while (!work.empty()) {
    auto &frame = work.back();
    auto kind = frame.kpipe.head_kind();
    if (!frame.expanded &&
        (kind == ::klisp::PipeHeadKind::Merge || kind == ::klisp::PipeHeadKind::Zip)) {
      std::size_t n_children = 0;
      if (kind == ::klisp::PipeHeadKind::Merge) {
        auto count = frame.kpipe.head_input_count();
        if (!count) {
          return Result<Pipe<::klisp::Value>, PipeError>::err(
              PipeError::custom_message(std::string(count.error().message())));
        }
        n_children = count.value();
      } else {
        n_children = 2;
      }
      frame.expanded = true;
      frame.child_count = n_children;
      ::klisp::Pipe parent = frame.kpipe;
      for (std::size_t i = n_children; i > 0; --i) {
        auto child = parent.head_input(i - 1);
        if (!child) {
          return Result<Pipe<::klisp::Value>, PipeError>::err(
              PipeError::custom_message(std::string(child.error().message())));
        }
        work.push_back(LowerFrame{std::move(child).value(), false, 0});
      }
      continue;
    }

    LowerFrame done = std::move(work.back());
    work.pop_back();

    Pipe<::klisp::Value> head_stream = Pipe<::klisp::Value>::empty();
    if (kind == ::klisp::PipeHeadKind::Merge) {
      std::vector<Pipe<::klisp::Value>> inputs;
      inputs.reserve(done.child_count);
      std::size_t base = results.size() - done.child_count;
      for (std::size_t i = 0; i < done.child_count; ++i) {
        inputs.push_back(std::move(results[base + i]));
      }
      results.erase(results.begin() + static_cast<std::ptrdiff_t>(base), results.end());
      head_stream = Pipe<::klisp::Value>::merge(std::move(inputs));
    } else if (kind == ::klisp::PipeHeadKind::Zip) {
      auto right = std::move(results.back());
      results.pop_back();
      auto left = std::move(results.back());
      results.pop_back();
      head_stream = Pipe<::klisp::Value>::zip(std::move(left), std::move(right))
                        .try_map([](std::pair<::klisp::Value, ::klisp::Value> p)
                                     -> Result<::klisp::Value, PipeError> {
                          auto tup =
                              ::klisp::Value::tuple({std::move(p.first), std::move(p.second)});
                          if (!tup) {
                            return Result<::klisp::Value, PipeError>::err(
                                PipeError::custom_message(std::string(tup.error().message())));
                          }
                          return Result<::klisp::Value, PipeError>::ok(std::move(tup).value());
                        });
    } else {
      auto leaf = lower_leaf_head(owner, done.kpipe, registry, limits, state);
      if (!leaf) {
        return leaf;
      }
      head_stream = std::move(leaf).value();
    }

    auto staged = apply_stages_to_stream(owner, done.kpipe, std::move(head_stream), registry,
                                         limits, state, cache);
    if (!staged) {
      return staged;
    }
    results.push_back(std::move(staged).value());
  }

  Pipe<::klisp::Value> stream = std::move(results.back()).with_cancel(limits.cancel);
  if (auto budget = state->resolved_budget(limits)) {
    stream = stream.with_memory_budget(make_memory_context(std::move(budget)));
  }
  return Result<Pipe<::klisp::Value>, PipeError>::ok(std::move(stream));
}

inline Task<Result<::klisp::Value, PipeError>> run_terminal_with_state(
    ::klisp::CompiledFn owner, ::klisp::PipeTerminal terminal,
    std::shared_ptr<const PipeRegistry> registry, PipeLimits limits,
    std::shared_ptr<StreamBudgetState> state) {
  auto kpipe = terminal.pipe();
  if (!kpipe) {
    co_return Result<::klisp::Value, PipeError>::err(
        PipeError::custom_message(std::string(kpipe.error().message())));
  }
  PrefixCache cache;
  auto lowered = lower_pipe_with_state(owner, kpipe.value(), registry, limits, state, &cache);
  if (!lowered) {
    co_return Result<::klisp::Value, PipeError>::err(std::move(lowered).error());
  }
  auto stream = std::move(lowered).value();

  switch (terminal.kind()) {
    case ::klisp::PipeTerminalKind::Collect: {
      auto items = co_await stream.collect();
      if (!items) {
        co_return Result<::klisp::Value, PipeError>::err(std::move(items).error());
      }
      auto list = ::klisp::Value::list(items.value());
      if (!list) {
        co_return Result<::klisp::Value, PipeError>::err(
            PipeError::custom_message(std::string(list.error().message())));
      }
      co_return Result<::klisp::Value, PipeError>::ok(std::move(list).value());
    }
    case ::klisp::PipeTerminalKind::Count: {
      auto n = co_await stream.count();
      if (!n) {
        co_return Result<::klisp::Value, PipeError>::err(std::move(n).error());
      }
      auto val = ::klisp::Value::integer(static_cast<std::int64_t>(n.value()));
      if (!val) {
        co_return Result<::klisp::Value, PipeError>::err(
            PipeError::custom_message(std::string(val.error().message())));
      }
      co_return Result<::klisp::Value, PipeError>::ok(std::move(val).value());
    }
    case ::klisp::PipeTerminalKind::First: {
      auto first = co_await stream.first();
      if (!first) {
        co_return Result<::klisp::Value, PipeError>::err(std::move(first).error());
      }
      auto opt = first.value().has_value() ? ::klisp::Value::some(*first.value())
                                           : ::klisp::Value::none();
      if (!opt) {
        co_return Result<::klisp::Value, PipeError>::err(
            PipeError::custom_message(std::string(opt.error().message())));
      }
      co_return Result<::klisp::Value, PipeError>::ok(std::move(opt).value());
    }
    case ::klisp::PipeTerminalKind::Fold: {
      auto init = terminal.init();
      auto fn = terminal.func();
      if (!init || !fn) {
        co_return Result<::klisp::Value, PipeError>::err(
            PipeError::custom_message("invalid pipe/fold terminal"));
      }
      auto f = std::move(fn).value();
      auto eff = owner.func_has_effects(f);
      bool is_eff = eff ? eff.value() : false;
      auto fold_guard = std::make_shared<BudgetGuard>(state->resolved_budget(limits));
      ::klisp::Value init_val = std::move(init).value();
      auto init_bc = fold_guard->set_bytes(value_heap_bytes(init_val), limits.cancel);
      if (!init_bc) {
        co_return Result<::klisp::Value, PipeError>::err(std::move(init_bc).error());
      }
      auto res = co_await stream.eval_fold(
          std::move(init_val),
          [owner, f, is_eff, registry, limits, state, fold_guard](::klisp::Value acc,
                                                                  ::klisp::Value item)
              -> Task<Result<::klisp::Value, PipeError>> {
            return [](::klisp::CompiledFn ow, ::klisp::Func func, bool effectful, ::klisp::Value a,
                      ::klisp::Value v, std::shared_ptr<const PipeRegistry> reg, PipeLimits lim,
                      std::shared_ptr<StreamBudgetState> st,
                      std::shared_ptr<BudgetGuard> fg) -> Task<Result<::klisp::Value, PipeError>> {
              auto out = effectful ? co_await eval_io_func(ow, func, {std::move(a), std::move(v)},
                                                           reg, lim, st)
                                   : eval_pure_func(ow, func, {std::move(a), std::move(v)}, lim, st);
              if (!out) {
                fg->release_all();
                co_return Result<::klisp::Value, PipeError>::err(std::move(out).error());
              }
              auto bc = fg->set_bytes(value_heap_bytes(out.value()), lim.cancel);
              if (!bc) {
                co_return Result<::klisp::Value, PipeError>::err(std::move(bc).error());
              }
              co_return Result<::klisp::Value, PipeError>::ok(std::move(out).value());
            }(owner, f, is_eff, std::move(acc), std::move(item), registry, limits, state,
              fold_guard);
          });
      fold_guard->release_all();
      co_return res;
    }
    case ::klisp::PipeTerminalKind::ForEach: {
      auto fn = terminal.func();
      if (!fn) {
        co_return Result<::klisp::Value, PipeError>::err(
            PipeError::custom_message("invalid pipe/for-each terminal"));
      }
      auto f = std::move(fn).value();
      auto eff = owner.func_has_effects(f);
      bool is_eff = eff ? eff.value() : false;
      auto count = std::make_shared<std::atomic<std::int64_t>>(0);
      auto res = co_await stream.eval_for_each(
          [owner, f, is_eff, registry, limits, state, count](::klisp::Value item)
              -> Task<Result<void, PipeError>> {
            return [](::klisp::CompiledFn ow, ::klisp::Func func, bool effectful, ::klisp::Value v,
                      std::shared_ptr<const PipeRegistry> reg, PipeLimits lim,
                      std::shared_ptr<StreamBudgetState> st,
                      std::shared_ptr<std::atomic<std::int64_t>> cnt)
                       -> Task<Result<void, PipeError>> {
              auto out = effectful
                             ? co_await eval_io_func(ow, func, {std::move(v)}, reg, lim, st)
                             : eval_pure_func(ow, func, {std::move(v)}, lim, st);
              if (!out) {
                co_return Result<void, PipeError>::err(std::move(out).error());
              }
              cnt->fetch_add(1, std::memory_order_relaxed);
              co_return Result<void, PipeError>::ok();
            }(owner, f, is_eff, std::move(item), registry, limits, state, count);
          });
      if (!res) {
        co_return Result<::klisp::Value, PipeError>::err(std::move(res).error());
      }
      auto val = ::klisp::Value::integer(count->load(std::memory_order_relaxed));
      if (!val) {
        co_return Result<::klisp::Value, PipeError>::err(
            PipeError::custom_message(std::string(val.error().message())));
      }
      co_return Result<::klisp::Value, PipeError>::ok(std::move(val).value());
    }
    default:
      co_return Result<::klisp::Value, PipeError>::err(
          PipeError::custom_message("unsupported klisp pipe terminal kind"));
  }
}

}

/// Plans lowered operators for a ::klisp::Pipe, fusing maximal pure Map/Filter/FilterMap
/// runs and reusing shared FusedSegments when a PrefixCache is supplied.
inline Result<std::vector<LoweredOp>, PipeError> plan_lowered_ops(
    const ::klisp::CompiledFn &owner, const ::klisp::Pipe &pipe, PrefixCache *cache = nullptr) {
  return detail::plan_ops_internal(owner, pipe, cache);
}

/// Lowers a ::klisp::Pipe blueprint into a kflow::Pipe<::klisp::Value>.
inline Result<Pipe<::klisp::Value>, PipeError> lower_pipe(const ::klisp::CompiledFn &owner,
                                                        const ::klisp::Pipe &pipe,
                                                        const PipeRegistry &registry,
                                                        const PipeLimits &limits = {},
                                                        PrefixCache *cache = nullptr) {
  auto reg = std::make_shared<PipeRegistry>(registry);
  auto state = std::make_shared<detail::StreamBudgetState>();
  return detail::lower_pipe_with_state(owner, pipe, reg, limits, state, cache);
}

/// Runs a single ::klisp::PipeTerminal to completion on kflow.
inline Task<Result<::klisp::Value, PipeError>> run_terminal(::klisp::CompiledFn owner,
                                                          ::klisp::PipeTerminal terminal,
                                                          PipeRegistry registry,
                                                          PipeLimits limits = {}) {
  auto reg = std::make_shared<PipeRegistry>(std::move(registry));
  auto state = std::make_shared<detail::StreamBudgetState>();
  co_return co_await detail::run_terminal_with_state(
      std::move(owner), std::move(terminal), std::move(reg), std::move(limits), std::move(state));
}

/// Drives a ::klisp::CompiledFn step loop to completion, handling commands and pipes.
inline Task<Result<::klisp::Value, PipeError>> drive(::klisp::CompiledFn fn,
                                                   std::vector<::klisp::Value> args,
                                                   PipeRegistry registry,
                                                   PipeLimits limits = {},
                                                   DriveOptions options = {}) {
  auto reg = std::make_shared<PipeRegistry>(std::move(registry));
  auto state = std::make_shared<detail::StreamBudgetState>();
  auto ok = state->check_cancel(limits);
  if (!ok) {
    co_return Result<::klisp::Value, PipeError>::err(std::move(ok).error());
  }
  auto j_res = ::klisp::Journal::create();
  if (!j_res) {
    co_return Result<::klisp::Value, PipeError>::err(
        PipeError::custom_message(std::string(j_res.error().message())));
  }
  auto journal = std::move(j_res).value();
  auto step_limits = detail::build_klisp_limits(
      options.step_fuel, limits.max_depth, limits.max_pipe_operators, options.max_steps,
      limits.cancel, state->resolved_budget(limits));
  if (!step_limits) {
    co_return Result<::klisp::Value, PipeError>::err(std::move(step_limits).error());
  }
  std::uint64_t fuel_spent = 0;

  for (;;) {
    auto cancel_ok = state->check_cancel(limits);
    if (!cancel_ok) {
      co_return Result<::klisp::Value, PipeError>::err(std::move(cancel_ok).error());
    }
    auto outcome = fn.step(args, journal, *step_limits.value(), fuel_spent);
    fuel_spent += outcome.fuel_used;
    auto fuel_ok = state->charge_fuel(outcome.fuel_used, limits);
    if (!fuel_ok) {
      co_return Result<::klisp::Value, PipeError>::err(std::move(fuel_ok).error());
    }
    if (!outcome.result) {
      co_return Result<::klisp::Value, PipeError>::err(
          detail::klisp_error_to_pipe_error(outcome.result.error(), limits));
    }
    auto step = std::move(outcome.result).value();
    if (step.kind == ::klisp::StepKind::Done && step.value) {
      co_return Result<::klisp::Value, PipeError>::ok(std::move(*step.value));
    }
    if (step.kind == ::klisp::StepKind::Command && step.command) {
      auto cmd_cancel = state->check_cancel(limits);
      if (!cmd_cancel) {
        co_return Result<::klisp::Value, PipeError>::err(std::move(cmd_cancel).error());
      }
      const auto &cmd = step.command->command;
      auto handler = reg->find_command(cmd.name);
      if (!handler) {
        co_return Result<::klisp::Value, PipeError>::err(
            PipeError::custom_message("unregistered command `" + cmd.name + "`"));
      }
      auto cmd_res = co_await (*handler)(cmd.args);
      if (cmd_res) {
        auto pushed = journal.push(cmd.name, cmd.args, cmd_res.value());
        if (!pushed) {
          co_return Result<::klisp::Value, PipeError>::err(
              PipeError::custom_message(std::string(pushed.error().message())));
        }
      } else {
        auto pushed = journal.push_error(cmd.name, cmd.args, cmd_res.error());
        if (!pushed) {
          co_return Result<::klisp::Value, PipeError>::err(
              PipeError::custom_message(std::string(pushed.error().message())));
        }
      }
      continue;
    }
    if (step.kind == ::klisp::StepKind::Pipe && step.pipe) {
      auto pipe_res =
          co_await detail::run_terminal_with_state(fn, step.pipe->terminal, reg, limits, state);
      if (pipe_res) {
        auto pushed = journal.push_pipe(step.pipe->terminal, pipe_res.value());
        if (!pushed) {
          co_return Result<::klisp::Value, PipeError>::err(
              PipeError::custom_message(std::string(pushed.error().message())));
        }
      } else {
        const auto *stage_fail = pipe_res.error().downcast_ref<StageFailureError>();
        if (stage_fail == nullptr && options.pipe_error_policy == PipeErrorPolicy::FailFast) {
          co_return Result<::klisp::Value, PipeError>::err(std::move(pipe_res).error());
        }
        ::klisp::result<void> pushed =
            stage_fail != nullptr
                ? journal.push_pipe_failed(step.pipe->terminal, stage_fail->value)
                : journal.push_pipe_error(step.pipe->terminal, pipe_res.error().message());
        if (!pushed) {
          co_return Result<::klisp::Value, PipeError>::err(
              PipeError::custom_message(std::string(pushed.error().message())));
        }
      }
      continue;
    }
    co_return Result<::klisp::Value, PipeError>::err(
        PipeError::custom_message("unexpected klisp step outcome"));
  }
}

}

#endif
