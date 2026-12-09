#include "klisp.hpp"

#include <cinttypes>
#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

#if defined(KLISP_FEATURE_PIPE)

namespace {

[[noreturn]] void fail(std::string_view what) {
  std::fprintf(stderr, "pipe_app: %.*s\n", static_cast<int>(what.size()), what.data());
  std::exit(EXIT_FAILURE);
}

[[noreturn]] void fail(std::string_view what, const klisp::Error &error) {
  std::string_view message = error.message();
  std::fprintf(stderr, "pipe_app: %.*s failed (kind %d): %.*s\n", static_cast<int>(what.size()),
               what.data(), static_cast<int>(error.kind()), static_cast<int>(message.size()),
               message.data());
  std::exit(EXIT_FAILURE);
}

template <class T, class E>
T expect(klisp::result<T, E> &&outcome, std::string_view what) {
  if (!outcome) {
    fail(what, outcome.error());
  }
  return std::move(outcome).value();
}

void expect(klisp::result<void> &&outcome, std::string_view what) {
  if (!outcome) {
    fail(what, outcome.error());
  }
}

klisp::Value integer(std::int64_t value) { return expect(klisp::Value::integer(value), "integer"); }

klisp::result<klisp::Value, klisp::Value> eval_callback(const klisp::CompiledFn &owner,
                                                        const klisp::Func &fn,
                                                        const std::vector<klisp::Value> &args) {
  if (!expect(owner.func_has_effects(fn), "func_has_effects")) {
    klisp::CallOutcome out = owner.apply_func(fn, args);
    if (!out.result) {
      if (out.result.error().call_error() == klisp::CallError::Failed) {
        if (auto failed = out.result.error().failed_value()) {
          return klisp::unexpected<klisp::Value>(std::move(*failed));
        }
      }
      fail("apply_func", out.result.error());
    }
    return std::move(out.result).value();
  }

  klisp::Journal sub_journal = expect(klisp::Journal::create(), "sub Journal::create");
  std::uint64_t spent = 0;
  for (;;) {
    klisp::StepOutcome out = owner.step_func(fn, args, sub_journal, klisp::Limits(), spent);
    spent += out.fuel_used;
    if (!out.result) {
      if (out.result.error().call_error() == klisp::CallError::Failed) {
        if (auto failed = out.result.error().failed_value()) {
          return klisp::unexpected<klisp::Value>(std::move(*failed));
        }
      }
      fail("step_func", out.result.error());
    }
    klisp::StepResult step = std::move(out.result).value();
    if (step.kind == klisp::StepKind::Done && step.value) {
      return std::move(*step.value);
    }
    if (step.kind == klisp::StepKind::Command && step.command) {
      const klisp::Command &cmd = step.command->command;
      if (cmd.name == "enrich" && cmd.args.size() == 1) {
        std::int64_t x = expect(cmd.args[0].as_int(), "enrich arg");
        expect(sub_journal.push(cmd.name, cmd.args, integer(x * 10)), "sub_journal push");
        continue;
      }
      fail("unexpected command inside stage callback");
    }
    fail("unexpected step kind inside stage callback");
  }
}

klisp::result<std::vector<klisp::Value>, klisp::Value> materialize_pipe(
    const klisp::CompiledFn &owner, const klisp::Pipe &pipe) {
  std::vector<klisp::Value> items;
  switch (pipe.head_kind()) {
    case klisp::PipeHeadKind::Empty:
      break;
    case klisp::PipeHeadKind::Once:
      items.push_back(expect(pipe.head_value(), "head_value"));
      break;
    case klisp::PipeHeadKind::FromList: {
      std::size_t n = expect(pipe.head_list_length(), "head_list_length");
      items.reserve(n);
      for (std::size_t i = 0; i < n; ++i) {
        items.push_back(expect(pipe.head_list_item(i), "head_list_item"));
      }
      break;
    }
    case klisp::PipeHeadKind::Source: {
      std::string_view name = expect(pipe.head_source_name(), "head_source_name");
      if (name != "events") {
        fail("unknown host pipe source");
      }
      std::int64_t n = expect(expect(pipe.head_source_arg(0), "source arg 0").as_int(), "as_int");
      for (std::int64_t i = 1; i <= n; ++i) {
        items.push_back(integer(i));
      }
      break;
    }
    default:
      fail("unsupported pipe head kind in demo runner");
  }

  std::size_t stages = expect(pipe.stage_count(), "stage_count");
  for (std::size_t s = 0; s < stages; ++s) {
    klisp::PipeStageKind kind = pipe.stage_kind(s);
    if (kind == klisp::PipeStageKind::Map) {
      klisp::Func fn = expect(pipe.stage_func(s), "map stage_func");
      std::vector<klisp::Value> next;
      next.reserve(items.size());
      for (const klisp::Value &item : items) {
        auto out = eval_callback(owner, fn, {item});
        if (!out) {
          return klisp::unexpected<klisp::Value>(std::move(out).error());
        }
        next.push_back(std::move(out).value());
      }
      items = std::move(next);
    } else if (kind == klisp::PipeStageKind::Filter) {
      klisp::Func fn = expect(pipe.stage_func(s), "filter stage_func");
      std::vector<klisp::Value> next;
      for (const klisp::Value &item : items) {
        auto out = eval_callback(owner, fn, {item});
        if (!out) {
          return klisp::unexpected<klisp::Value>(std::move(out).error());
        }
        if (expect(out.value().as_bool(), "filter bool")) {
          next.push_back(item);
        }
      }
      items = std::move(next);
    } else if (kind == klisp::PipeStageKind::Take) {
      std::int64_t limit = expect(pipe.stage_int(s), "take stage_int");
      if (limit <= 0) {
        items.clear();
      } else if (static_cast<std::size_t>(limit) < items.size()) {
        items.resize(static_cast<std::size_t>(limit));
      }
    } else {
      fail("unsupported pipe stage kind in demo runner");
    }
  }
  return items;
}

klisp::result<klisp::Value, klisp::Value> run_terminal(const klisp::CompiledFn &owner,
                                                       const klisp::PipeTerminal &terminal) {
  klisp::Pipe pipe = expect(terminal.pipe(), "terminal pipe");
  auto items = materialize_pipe(owner, pipe);
  if (!items) {
    return klisp::unexpected<klisp::Value>(std::move(items).error());
  }
  switch (terminal.kind()) {
    case klisp::PipeTerminalKind::Collect:
      return expect(klisp::Value::list(items.value()), "Value::list");
    case klisp::PipeTerminalKind::Count:
      return integer(static_cast<std::int64_t>(items.value().size()));
    case klisp::PipeTerminalKind::Fold: {
      klisp::Value acc = expect(terminal.init(), "fold init");
      klisp::Func step = expect(terminal.func(), "fold func");
      for (const klisp::Value &item : items.value()) {
        auto next = eval_callback(owner, step, {acc, item});
        if (!next) {
          return klisp::unexpected<klisp::Value>(std::move(next).error());
        }
        acc = std::move(next).value();
      }
      return acc;
    }
    default:
      fail("unsupported pipe terminal kind in demo runner");
  }
}

klisp::Value drive_to_done(const klisp::CompiledFn &fn, const std::vector<klisp::Value> &args) {
  klisp::Journal journal = expect(klisp::Journal::create(), "Journal::create");
  std::uint64_t spent = 0;
  for (;;) {
    klisp::StepOutcome out = fn.step(args, journal, klisp::Limits(), spent);
    spent += out.fuel_used;
    klisp::StepResult step = expect(std::move(out.result), "step");
    if (step.kind == klisp::StepKind::Done && step.value) {
      return std::move(*step.value);
    }
    if (step.kind == klisp::StepKind::Pipe && step.pipe) {
      auto terminal_out = run_terminal(fn, step.pipe->terminal);
      if (terminal_out) {
        expect(journal.push_pipe(step.pipe->terminal, terminal_out.value()), "push_pipe");
      } else {
        expect(journal.push_pipe_failed(step.pipe->terminal, terminal_out.error()),
               "push_pipe_failed");
      }
      continue;
    }
    fail("unexpected step outcome");
  }
}

klisp::Dialect pipe_dialect() {
  klisp::DialectBuilder builder = expect(klisp::DialectBuilder::create(), "DialectBuilder::create");
  klisp::Type int_type = expect(klisp::Type::integer(), "Type::integer");
  expect(builder.pipe_source("events", {int_type}, int_type), "pipe_source events");
  expect(builder.command("enrich", {int_type}, int_type), "command enrich");
  return expect(builder.build(), "build");
}

void run_demo() {
  klisp::Dialect dialect = pipe_dialect();

  klisp::CompiledFn sum_top = expect(
      klisp::declare_with(dialect, "sum_top",
                          "(fn [^int n] "
                          "  (pipe/fold "
                          "    (pipe/take "
                          "      (pipe/map "
                          "        (pipe/filter (events n) (fn [x] (> x 1))) "
                          "        (fn [x] (enrich x))) "
                          "      3) "
                          "    0 "
                          "    (fn [acc x] (+ acc x))))"),
      "declare sum_top");
  klisp::Value total = drive_to_done(sum_top, {integer(6)});
  std::printf("1. sum_top(6) = %" PRId64 "\n", expect(total.as_int(), "total as_int"));

  klisp::CompiledFn safe_collect = expect(
      klisp::declare_with(dialect, "safe_collect",
                          "(fn [^(list int) xs] "
                          "  (recover "
                          "    (pipe/collect "
                          "      (pipe/map (pipe/from_list xs) "
                          "                (fn [x] (if (< x 0) (fail \"negative\") (* x 2))))) "
                          "    err '()))"),
      "declare safe_collect");
  klisp::Value ok_list =
      drive_to_done(safe_collect, {expect(klisp::Value::list({integer(1), integer(2), integer(3)}),
                                          "ok input list")});
  std::printf("2. safe_collect([1 2 3]) = %s\n", expect(ok_list.to_edn(), "ok_list edn").c_str());

  klisp::Value bad_list =
      drive_to_done(safe_collect, {expect(klisp::Value::list({integer(1), integer(-5), integer(3)}),
                                          "bad input list")});
  std::printf("3. safe_collect([1 -5 3]) = %s\n",
              expect(bad_list.to_edn(), "bad_list edn").c_str());
}

}

int main() {
  if (!klisp::abi_matches()) {
    fail("klisp.hpp and the linked klisp-capi disagree on the ABI version");
  }
  run_demo();
  return EXIT_SUCCESS;
}

#else

int main() {
  std::fputs("pipe_app needs klisp-capi built with the pipe feature\n", stderr);
  return EXIT_FAILURE;
}

#endif
