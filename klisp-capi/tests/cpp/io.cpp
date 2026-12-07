#include "check.hpp"

#include <cstdint>
#include <optional>
#include <string>
#include <string_view>
#include <type_traits>
#include <utility>
#include <vector>

#if defined(KLISP_FEATURE_IO)

using klisp::BatchStepOutcome;
using klisp::BatchStepResult;
using klisp::CallError;
using klisp::CompiledFn;
using klisp::DialectBuilder;
using klisp::ErrorKind;
using klisp::IndexedCommand;
using klisp::IoCache;
using klisp::Journal;
using klisp::Limits;
using klisp::StepKind;
using klisp::StepOutcome;
using klisp::StepResult;
using klisp::Type;
using klisp::Value;

static_assert(!std::is_copy_constructible_v<Journal>);
static_assert(!std::is_copy_constructible_v<IoCache>);
static_assert(std::is_nothrow_move_constructible_v<Journal>);
static_assert(std::is_nothrow_move_assignable_v<Journal>);
static_assert(std::is_nothrow_move_constructible_v<IoCache>);
static_assert(std::is_nothrow_move_assignable_v<IoCache>);
static_assert(!std::is_convertible_v<int, StepOutcome>);
static_assert(!std::is_convertible_v<int, BatchStepOutcome>);

static constexpr std::string_view enrich_order_source = R"((fn [^text user_id ^int order_id]
  (let [tier (fetch_profile user_id)
        risk_band (fetch_risk_band order_id)]
    (str tier ":" risk_band))))";

static constexpr std::string_view process_checkout_source = R"((fn [^int order_id ^int amount]
  (recover
    (let [tx_id (charge_card order_id amount)
          _     (record_audit order_id "paid")]
      (str "paid:" (if (> tx_id 0) "9001" "0")))
    err
      (let [_ (record_audit order_id err)]
        (str "queued_retry:" err)))))";

static klisp::Dialect host_dialect() {
  DialectBuilder builder = OK(DialectBuilder::create());
  Type integer = OK(Type::integer());
  Type text = OK(Type::text());
  Type boolean = OK(Type::boolean());
  OK(builder.command("fetch_profile", {text}, text));
  OK(builder.command("fetch_risk_band", {integer}, text));
  OK(builder.command("charge_card", {integer, integer}, integer));
  OK(builder.command("record_audit", {integer, text}, boolean));
  return OK(builder.build());
}

static CompiledFn host_fn(std::string_view name, std::string_view source) {
  return OK(klisp::declare_with(host_dialect(), name, source));
}

static CompiledFn enrich_order() { return host_fn("enrich_order", enrich_order_source); }

static CompiledFn process_checkout() { return host_fn("process_checkout", process_checkout_source); }

static Value text(std::string_view value) { return OK(Value::text(value)); }

static Value integer(std::int64_t value) { return OK(Value::integer(value)); }

static std::vector<Value> enrich_args() { return {text("usr-42"), integer(1001)}; }

static std::vector<Value> checkout_args() { return {integer(1001), integer(170)}; }

static bool same(const std::vector<Value> &left, const std::vector<Value> &right) {
  if (left.size() != right.size()) {
    return false;
  }
  for (std::size_t i = 0; i < left.size(); ++i) {
    if (OK(left[i].to_edn()) != OK(right[i].to_edn())) {
      return false;
    }
  }
  return true;
}

static bool is_text(const std::optional<Value> &value, std::string_view expected) {
  return value.has_value() && value->kind() == klisp::ValueKind::Text &&
         OK(value->as_text()) == expected;
}

static bool issued(const StepResult &step, std::size_t index, std::string_view name,
                   const std::vector<Value> &args) {
  return step.kind == StepKind::Command && !step.value && step.command &&
         step.command->index == index && step.command->command.name == name &&
         same(step.command->command.args, args);
}

static bool contains(std::string_view text, std::string_view part) {
  return text.find(part) != std::string_view::npos;
}

static Journal filled_journal() {
  Journal journal = OK(Journal::create());
  OK(journal.push("fetch_profile", {text("usr-42")}, text("gold")));
  OK(journal.push_failed("charge_card", checkout_args(), integer(7)));
  OK(journal.push_error("record_audit", {integer(1001), text("paid")}, "audit down"));
  return journal;
}

static void given_a_new_journal_when_entries_are_pushed_then_each_reads_back_as_pushed() {
  Journal empty = OK(Journal::create());
  CHECK(OK(empty.size()) == 0);
  Journal journal = filled_journal();
  CHECK(OK(journal.size()) == 3);
  CHECK(OK(journal.entry_command(0)) == "fetch_profile");
  CHECK(same(OK(journal.entry_args(0)), {text("usr-42")}));
  CHECK(OK(OK(journal.entry_result(0)).as_text()) == "gold");
  CHECK(!OK(journal.entry_has_failed(0)));
  CHECK(!OK(journal.entry_failed(0)).has_value());
  CHECK(OK(journal.entry_command(1)) == "charge_card");
  CHECK(same(OK(journal.entry_args(1)), checkout_args()));
  CHECK(OK(journal.entry_has_failed(1)));
  CHECK(OK(OK(journal.entry_failed(1))->as_int()) == 7);
  CHECK(!OK(OK(journal.entry_result(1)).is_some()));
  CHECK(OK(journal.entry_command(2)) == "record_audit");
  CHECK(is_text(OK(journal.entry_failed(2)), "audit down"));
}

static void given_an_index_past_the_end_when_an_entry_is_read_then_it_is_refused() {
  Journal journal = filled_journal();
  CHECK(journal.entry_command(3).error().kind() == ErrorKind::InvalidArgument);
  CHECK(journal.entry_args(3).error().kind() == ErrorKind::InvalidArgument);
  CHECK(journal.entry_result(3).error().kind() == ErrorKind::InvalidArgument);
  CHECK(journal.entry_has_failed(3).error().kind() == ErrorKind::InvalidArgument);
  CHECK(journal.entry_failed(3).error().kind() == ErrorKind::InvalidArgument);
}

static void given_a_filled_journal_when_written_to_text_and_read_back_then_it_is_unchanged() {
  Journal journal = filled_journal();
  std::string saved = OK(journal.to_text());
  CHECK(contains(saved, ":command \"fetch_profile\""));
  CHECK(contains(saved, ":failed \"audit down\""));
  Journal restored = OK(Journal::from_text(saved));
  CHECK(OK(restored.size()) == 3);
  CHECK(OK(restored.to_text()) == saved);
  CHECK(OK(OK(restored.entry_failed(1))->as_int()) == 7);
  Journal bounded = OK(Journal::from_text_with(saved, saved.size(), KLISP_DEFAULT_MAX_NESTING));
  CHECK(OK(bounded.to_text()) == saved);
}

static void given_bad_or_oversized_journal_text_when_read_then_it_fails_with_a_journal_error() {
  CHECK(Journal::from_text("(not a journal").error().kind() == ErrorKind::Journal);
  std::string saved = OK(filled_journal().to_text());
  auto oversized = Journal::from_text_with(saved, saved.size() - 1, KLISP_DEFAULT_MAX_NESTING);
  CHECK(oversized.error().kind() == ErrorKind::Journal);
  CHECK(Journal::from_text("\xff").error().kind() == ErrorKind::InvalidArgument);
}

static void given_bad_or_oversized_cache_text_when_read_then_it_fails_with_an_artifact_error() {
  std::string empty = OK(OK(IoCache::create()).to_text());
  CHECK(OK(OK(IoCache::from_text(empty)).to_text()) == empty);
  CHECK(IoCache::from_text("{:bad").error().kind() == ErrorKind::Artifact);
  auto oversized = IoCache::from_text_with(empty, empty.size() - 1, KLISP_DEFAULT_MAX_NESTING);
  CHECK(oversized.error().kind() == ErrorKind::Artifact);
}

static void given_enrich_order_when_step_batch_runs_then_the_frontier_is_fetch_profile() {
  BatchStepOutcome outcome = enrich_order().step_batch(enrich_args(), OK(Journal::create()));
  CHECK(outcome.fuel_used > 0);
  BatchStepResult batch = OK(std::move(outcome.result));
  CHECK(batch.kind == StepKind::Commands);
  CHECK(!batch.value);
  CHECK(batch.commands.size() == 1);
  CHECK(batch.commands[0].index == 0);
  CHECK(batch.commands[0].command.name == "fetch_profile");
  CHECK(same(batch.commands[0].command.args, {text("usr-42")}));
}

static void given_a_full_journal_when_step_batch_runs_then_it_is_done() {
  Journal journal = OK(Journal::create());
  OK(journal.push("fetch_profile", {text("usr-42")}, text("gold")));
  OK(journal.push("fetch_risk_band", {integer(1001)}, text("low")));
  BatchStepResult batch = OK(enrich_order().step_batch(enrich_args(), journal).result);
  CHECK(batch.kind == StepKind::Done);
  CHECK(batch.commands.empty());
  CHECK(is_text(batch.value, "gold:low"));
}

struct Outbox {
  std::string artifact;
  std::string journal;
  std::string cache;
  std::string pending;
  std::uint64_t fuel_spent = 0;
};

static Outbox suspend_checkout() {
  CompiledFn checkout = process_checkout();
  Journal journal = OK(Journal::create());
  IoCache cache = OK(IoCache::create());
  StepOutcome first = checkout.step_cached(checkout_args(), journal, cache);
  StepResult step = OK(std::move(first.result));
  CHECK(issued(step, 0, "charge_card", checkout_args()));
  return Outbox{OK(checkout.to_artifact_text()), OK(journal.to_text()), OK(cache.to_text()),
                step.command ? step.command->command.name : std::string(), first.fuel_used};
}

struct Resumed {
  StepResult audit;
  StepResult last;
  std::string journal;
};

static Resumed resume_checkout(const Outbox &outbox, std::optional<std::int64_t> tx_id,
                               std::string_view decline) {
  CompiledFn restored = OK(CompiledFn::from_artifact_text(outbox.artifact));
  Journal journal = OK(Journal::from_text(outbox.journal));
  IoCache cache = OK(IoCache::from_text(outbox.cache));
  if (tx_id) {
    OK(journal.push("charge_card", checkout_args(), integer(*tx_id)));
  } else {
    OK(journal.push_error("charge_card", checkout_args(), decline));
  }
  std::uint64_t spent = outbox.fuel_spent;
  StepOutcome audit = restored.step_cached(checkout_args(), journal, cache, Limits(), spent);
  spent += audit.fuel_used;
  StepResult audit_step = OK(std::move(audit.result));
  if (audit_step.command) {
    const klisp::Command &command = audit_step.command->command;
    OK(journal.push(command.name, command.args, OK(Value::boolean(true))));
  }
  StepResult last = OK(restored.step_cached(checkout_args(), journal, cache, Limits(), spent).result);
  return Resumed{std::move(audit_step), std::move(last), OK(journal.to_text())};
}

static void given_a_checkout_suspended_to_text_when_resumed_after_a_charge_then_it_is_paid() {
  Outbox outbox = suspend_checkout();
  CHECK(outbox.pending == "charge_card");
  CHECK(outbox.fuel_spent > 0);
  CHECK(OK(OK(Journal::from_text(outbox.journal)).size()) == 0);
  Resumed resumed = resume_checkout(outbox, 9001, "");
  CHECK(issued(resumed.audit, 1, "record_audit", {integer(1001), text("paid")}));
  CHECK(resumed.last.kind == StepKind::Done);
  CHECK(is_text(resumed.last.value, "paid:9001"));
  CHECK(contains(resumed.journal, ":command \"charge_card\""));
  CHECK(contains(resumed.journal, ":command \"record_audit\""));
}

static void given_a_checkout_suspended_to_text_when_the_charge_fails_then_recover_queues_a_retry() {
  Resumed resumed = resume_checkout(suspend_checkout(), std::nullopt, "card_declined");
  CHECK(issued(resumed.audit, 1, "record_audit", {integer(1001), text("card_declined")}));
  CHECK(is_text(resumed.last.value, "queued_retry:card_declined"));
  CHECK(contains(resumed.journal, ":failed \"card_declined\""));
}

static void given_a_filled_cache_restored_from_text_when_resumed_then_it_uses_less_fuel_than_a_replay() {
  Outbox outbox = suspend_checkout();
  IoCache restored = OK(IoCache::from_text(outbox.cache));
  CHECK(OK(restored.to_text()) == outbox.cache);
  CHECK(outbox.cache != OK(OK(IoCache::create()).to_text()));
  CompiledFn checkout = process_checkout();
  Journal journal = OK(Journal::from_text(outbox.journal));
  OK(journal.push("charge_card", checkout_args(), integer(9001)));
  StepOutcome resumed = checkout.step_cached(checkout_args(), journal, restored);
  StepOutcome replayed = checkout.step(checkout_args(), journal);
  CHECK(issued(OK(std::move(resumed.result)), 1, "record_audit", {integer(1001), text("paid")}));
  CHECK(issued(OK(std::move(replayed.result)), 1, "record_audit", {integer(1001), text("paid")}));
  CHECK(resumed.fuel_used > 0);
  CHECK(resumed.fuel_used < replayed.fuel_used);
}

struct Walked {
  Journal journal;
  std::uint64_t spent = 0;
};

static Walked walk_enrich(const CompiledFn &enrich) {
  Walked walked{OK(Journal::create()), 0};
  const std::pair<IndexedCommand, std::string_view> expected[] = {
      {IndexedCommand{0, klisp::Command{"fetch_profile", {text("usr-42")}}}, "gold"},
      {IndexedCommand{1, klisp::Command{"fetch_risk_band", {integer(1001)}}}, "low"},
  };
  for (const auto &[command, answer] : expected) {
    StepOutcome outcome = enrich.step(enrich_args(), walked.journal, Limits(), walked.spent);
    CHECK(outcome.fuel_used > 0);
    StepResult step = OK(std::move(outcome.result));
    CHECK(issued(step, command.index, command.command.name, command.command.args));
    OK(walked.journal.push(command.command.name, command.command.args, text(answer)));
    walked.spent += outcome.fuel_used;
  }
  return walked;
}

static void given_a_function_needing_two_commands_when_stepped_one_at_a_time_then_it_is_done() {
  CompiledFn enrich = enrich_order();
  Walked walked = walk_enrich(enrich);
  StepResult last = OK(enrich.step(enrich_args(), walked.journal, Limits(), walked.spent).result);
  CHECK(last.kind == StepKind::Done);
  CHECK(!last.command);
  CHECK(is_text(last.value, "gold:low"));
}

template <class LastStep>
static void check_fuel_spent_bounds_the_last_step(std::uint64_t spent, LastStep &&last_step) {
  std::uint64_t last = last_step(Limits()).fuel_used;
  Limits enough = OK(Limits::create());
  OK(enough.set_fuel(spent + last));
  auto finished = last_step(enough);
  CHECK(finished.fuel_used == last);
  CHECK(is_text(OK(std::move(finished.result)).value, "gold:low"));
  Limits short_fuel = OK(Limits::create());
  OK(short_fuel.set_fuel(spent + last - 1));
  auto starved = last_step(short_fuel);
  CHECK(!starved.result && starved.result.error().call_error() == CallError::Fuel);
  CHECK(starved.fuel_used > 0);
}

static void given_a_chain_whose_fuel_runs_out_on_its_last_step_then_that_step_fails_with_fuel() {
  CompiledFn enrich = enrich_order();
  Walked walked = walk_enrich(enrich);
  check_fuel_spent_bounds_the_last_step(walked.spent, [&](const Limits &limits) {
    return enrich.step(enrich_args(), walked.journal, limits, walked.spent);
  });
}

static void given_a_cached_chain_whose_fuel_runs_out_on_its_last_step_then_that_step_fails_with_fuel() {
  CompiledFn enrich = enrich_order();
  Walked walked = walk_enrich(enrich);
  check_fuel_spent_bounds_the_last_step(walked.spent, [&](const Limits &limits) {
    IoCache cache = OK(IoCache::create());
    return enrich.step_cached(enrich_args(), walked.journal, cache, limits, walked.spent);
  });
}

static void given_a_batch_chain_whose_fuel_runs_out_on_its_last_step_then_that_step_fails_with_fuel() {
  CompiledFn enrich = enrich_order();
  Walked walked = walk_enrich(enrich);
  check_fuel_spent_bounds_the_last_step(walked.spent, [&](const Limits &limits) {
    return enrich.step_batch(enrich_args(), walked.journal, limits, walked.spent);
  });
}

static void given_a_journal_naming_another_command_when_stepped_then_it_fails_with_journal() {
  Journal journal = OK(Journal::create());
  OK(journal.push("fetch_risk_band", {integer(1001)}, text("low")));
  StepOutcome diverged = enrich_order().step(enrich_args(), journal);
  CHECK(diverged.result.error().kind() == ErrorKind::Call);
  CHECK(diverged.result.error().call_error() == CallError::Journal);
}

static void given_max_steps_below_the_commands_needed_when_stepped_then_it_fails_with_steps() {
  Journal journal = OK(Journal::create());
  OK(journal.push("fetch_profile", {text("usr-42")}, text("gold")));
  Limits limits = OK(Limits::create());
  OK(limits.set_max_steps(1));
  StepOutcome capped = enrich_order().step(enrich_args(), journal, limits);
  CHECK(capped.result.error().call_error() == CallError::Steps);
  BatchStepOutcome batch = enrich_order().step_batch(enrich_args(), journal, limits);
  CHECK(batch.result.error().call_error() == CallError::Steps);
}

static void given_a_command_error_with_no_recover_when_stepped_then_the_fail_escapes_with_its_value() {
  Journal journal = OK(Journal::create());
  OK(journal.push_error("fetch_profile", {text("usr-42")}, "profile down"));
  StepOutcome failed = enrich_order().step(enrich_args(), journal);
  CHECK(failed.result.error().call_error() == CallError::Failed);
  CHECK(is_text(failed.result.error().failed_value(), "profile down"));
}

static void given_a_pure_function_when_stepped_then_every_step_kind_is_done_at_once() {
  CompiledFn twice = host_fn("twice", "(fn ^int [^int x] (* x 2))");
  std::vector<Value> args = {integer(21)};
  Journal journal = OK(Journal::create());
  IoCache cache = OK(IoCache::create());
  StepResult stepped = OK(twice.step(args, journal).result);
  CHECK(stepped.kind == StepKind::Done);
  CHECK(OK(stepped.value->as_int()) == 42);
  CHECK(OK(OK(twice.step_cached(args, journal, cache).result).value->as_int()) == 42);
  BatchStepResult batch = OK(twice.step_batch(args, journal).result);
  CHECK(batch.kind == StepKind::Done);
  CHECK(OK(batch.value->as_int()) == 42);
  OK(journal.push("fetch_profile", {text("a")}, text("b")));
  CHECK(twice.step(args, journal).result.error().call_error() == CallError::Journal);
}

static void given_too_few_arguments_when_stepped_then_it_fails_with_arity_and_no_fuel() {
  StepOutcome stepped = enrich_order().step({text("usr-42")}, OK(Journal::create()));
  CHECK(stepped.result.error().call_error() == CallError::Arity);
  CHECK(stepped.fuel_used == 0);
}

static void given_moved_from_handles_when_used_then_each_call_is_refused_without_running() {
  Journal journal = OK(Journal::create());
  Journal kept = std::move(journal);
  CHECK(!journal.valid());
  CHECK(kept.valid());
  CHECK(journal.push("fetch_profile", {text("a")}, text("b")).error().kind() ==
        ErrorKind::InvalidArgument);
  CHECK(journal.push_failed("fetch_profile", {}, text("b")).error().kind() ==
        ErrorKind::InvalidArgument);
  CHECK(journal.push_error("fetch_profile", {}, "x").error().kind() == ErrorKind::InvalidArgument);
  CHECK(journal.size().error().kind() == ErrorKind::InvalidArgument);
  CHECK(journal.entry_command(0).error().kind() == ErrorKind::InvalidArgument);
  CHECK(journal.to_text().error().kind() == ErrorKind::InvalidArgument);
  IoCache cache = OK(IoCache::create());
  IoCache kept_cache = std::move(cache);
  CHECK(!cache.valid());
  CHECK(cache.to_text().error().kind() == ErrorKind::InvalidArgument);
  CompiledFn enrich = enrich_order();
  StepOutcome no_journal = enrich.step(enrich_args(), journal);
  CHECK(no_journal.result.error().kind() == ErrorKind::InvalidArgument);
  CHECK(no_journal.fuel_used == 0);
  StepOutcome no_cache = enrich.step_cached(enrich_args(), kept, cache);
  CHECK(no_cache.result.error().kind() == ErrorKind::InvalidArgument);
  CHECK(no_cache.result.error().message() == "cache is null");
  BatchStepOutcome no_batch_journal = enrich.step_batch(enrich_args(), journal);
  CHECK(no_batch_journal.result.error().kind() == ErrorKind::InvalidArgument);
  CompiledFn moved = std::move(enrich);
  CHECK(enrich.step(enrich_args(), kept).result.error().kind() == ErrorKind::InvalidArgument);
  CHECK(enrich.step_batch(enrich_args(), kept).fuel_used == 0);
  Value gone = text("usr-42");
  Value taken = std::move(gone);
  CHECK(moved.step({gone, integer(1001)}, kept).result.error().kind() ==
        ErrorKind::InvalidArgument);
  CHECK(kept.push("fetch_profile", {gone}, text("b")).error().kind() == ErrorKind::InvalidArgument);
  CHECK(OK(kept.size()) == 0);
  StepResult first = OK(moved.step_cached({taken, integer(1001)}, kept, kept_cache).result);
  CHECK(issued(first, 0, "fetch_profile", {text("usr-42")}));
}

int main() {
  RUN(given_a_new_journal_when_entries_are_pushed_then_each_reads_back_as_pushed);
  RUN(given_an_index_past_the_end_when_an_entry_is_read_then_it_is_refused);
  RUN(given_a_filled_journal_when_written_to_text_and_read_back_then_it_is_unchanged);
  RUN(given_bad_or_oversized_journal_text_when_read_then_it_fails_with_a_journal_error);
  RUN(given_bad_or_oversized_cache_text_when_read_then_it_fails_with_an_artifact_error);
  RUN(given_enrich_order_when_step_batch_runs_then_the_frontier_is_fetch_profile);
  RUN(given_a_full_journal_when_step_batch_runs_then_it_is_done);
  RUN(given_a_checkout_suspended_to_text_when_resumed_after_a_charge_then_it_is_paid);
  RUN(given_a_checkout_suspended_to_text_when_the_charge_fails_then_recover_queues_a_retry);
  RUN(given_a_filled_cache_restored_from_text_when_resumed_then_it_uses_less_fuel_than_a_replay);
  RUN(given_a_function_needing_two_commands_when_stepped_one_at_a_time_then_it_is_done);
  RUN(given_a_chain_whose_fuel_runs_out_on_its_last_step_then_that_step_fails_with_fuel);
  RUN(given_a_cached_chain_whose_fuel_runs_out_on_its_last_step_then_that_step_fails_with_fuel);
  RUN(given_a_batch_chain_whose_fuel_runs_out_on_its_last_step_then_that_step_fails_with_fuel);
  RUN(given_a_journal_naming_another_command_when_stepped_then_it_fails_with_journal);
  RUN(given_max_steps_below_the_commands_needed_when_stepped_then_it_fails_with_steps);
  RUN(given_a_command_error_with_no_recover_when_stepped_then_the_fail_escapes_with_its_value);
  RUN(given_a_pure_function_when_stepped_then_every_step_kind_is_done_at_once);
  RUN(given_too_few_arguments_when_stepped_then_it_fails_with_arity_and_no_fuel);
  RUN(given_moved_from_handles_when_used_then_each_call_is_refused_without_running);
  return check::finish("io");
}

#else

int main() { return check::finish("io (io feature off)"); }

#endif
