/* examples/host_app.rs ported to klisp.hpp: klisp as a policy engine and durable workflow runner.
 * ctest runs it as host_app_cpp and compares its output with tests/host_app.expected. */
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

#if defined(KLISP_FEATURE_IO) && defined(KLISP_FEATURE_MACROS) && \
    defined(KLISP_FEATURE_MODULES) && defined(KLISP_FEATURE_INCLUDE)

namespace {

constexpr std::string_view pricing_include = R"klisp(
        (defsyntax clamp_min
          ([?val ?floor]
           (let [v ?val f ?floor]
             (if (< v f) f v))))

        (def private_tag_list
          (fn [a b] (cons a (cons b '()))))

        (def apply_vip_discount
          (fn [^int amount ^bool vip]
            (if vip
              (clamp_min (- amount 30) 0)
              amount)))
    )klisp";

constexpr std::string_view host_module_source = R"klisp(
        (include "pricing.klisp")

        (def approve_order
          (pred [^int amount ^bool vip]
            (let [tags (private_tag_list "order" "checked")
                  net  (apply_vip_discount amount vip)]
              (and (not (is_nil (car tags)))
                   (<= net 500)))))

        (def compute_net_total
          (fn [^int amount ^bool vip]
            (apply_vip_discount amount vip)))

        (def enrich_order
          (fn [^text user_id ^int order_id]
            (let [tier (fetch_profile user_id)
                  risk_band (fetch_risk_band order_id)]
              (str tier ":" risk_band))))

        (def process_checkout
          (fn [^int order_id ^int amount]
            (recover
              (let [tx_id (charge_card order_id amount)
                    _     (record_audit order_id "paid")]
                (str "paid:" (if (> tx_id 0) "9001" "0")))
              err
                (do
                  (record_audit order_id err)
                  (str "queued_retry:" err)))))
    )klisp";

constexpr std::string_view bad_module_source =
    "(def broken_total\n  (fn [^int amount]\n    (+ amount missing_rate)))\n";

[[noreturn]] void fail(std::string_view what) {
  std::fprintf(stderr, "host_app: %.*s\n", static_cast<int>(what.size()), what.data());
  std::exit(EXIT_FAILURE);
}

[[noreturn]] void fail(std::string_view what, const klisp::Error &error) {
  std::string_view message = error.message();
  std::fprintf(stderr, "host_app: %.*s failed (kind %d): %.*s\n", static_cast<int>(what.size()),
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

klisp::Value boolean(bool value) { return expect(klisp::Value::boolean(value), "boolean"); }

klisp::Value text(std::string_view value) { return expect(klisp::Value::text(value), "text"); }

struct ByteBudget {
  std::size_t limit;
  std::size_t used = 0;

  bool charge(std::size_t bytes) {
    std::size_t next = bytes > SIZE_MAX - used ? SIZE_MAX : used + bytes;
    if (next > limit) {
      return false;
    }
    used = next;
    return true;
  }

  void release(std::size_t bytes) { used = bytes > used ? 0 : used - bytes; }
};

klisp::result<std::string, std::string> load_include(std::string_view name) {
  if (name == "pricing.klisp") {
    return std::string(pricing_include);
  }
  return klisp::unexpected<std::string>("unknown include `" + std::string(name) + "`");
}

klisp::Dialect host_dialect() {
  klisp::DialectBuilder builder = expect(klisp::DialectBuilder::create(), "DialectBuilder::create");
  expect(builder.with_standard_prelude(), "with_standard_prelude");
  expect(builder.with_loader(load_include), "with_loader");
  klisp::Type int_type = expect(klisp::Type::integer(), "Type::integer");
  klisp::Type text_type = expect(klisp::Type::text(), "Type::text");
  klisp::Type bool_type = expect(klisp::Type::boolean(), "Type::boolean");
  expect(builder.command("fetch_profile", {text_type}, text_type), "command fetch_profile");
  expect(builder.command("fetch_risk_band", {int_type}, text_type), "command fetch_risk_band");
  expect(builder.command("charge_card", {int_type, int_type}, int_type), "command charge_card");
  expect(builder.command("record_audit", {int_type, text_type}, bool_type),
         "command record_audit");
  return expect(builder.build(), "build");
}

klisp::Module compile_host_module() {
  return expect(klisp::declare_module(host_dialect(), "checkout_engine", host_module_source),
                "declare_module checkout_engine");
}

struct Policy {
  bool approved;
  std::int64_t net_total;
};

Policy evaluate_order_policy(const klisp::Module &module, std::int64_t amount, bool vip,
                             std::uint64_t fuel, std::size_t mem_limit) {
  klisp::CompiledFn approve = expect(module.get("approve_order"), "get approve_order");
  klisp::CompiledFn net_total = expect(module.get("compute_net_total"), "get compute_net_total");
  std::vector<klisp::Value> args = {integer(amount), boolean(vip)};
  ByteBudget budget{mem_limit};
  klisp::Limits limits = expect(klisp::Limits::create(), "Limits::create");
  expect(limits.set_fuel(fuel), "set_fuel");
  expect(limits.set_budget([&budget](std::size_t bytes) { return budget.charge(bytes); },
                           [&budget](std::size_t bytes) { budget.release(bytes); }),
         "set_budget");
  klisp::Value approved = expect(approve.call(args, limits).result, "call approve_order");
  klisp::Value net = expect(net_total.call(args, limits).result, "call compute_net_total");
  return Policy{expect(approved.as_bool(), "approved as bool"), expect(net.as_int(), "net as int")};
}

std::vector<klisp::IndexedCommand> collect_enrichment_batch(const klisp::CompiledFn &action,
                                                            std::string_view user_id,
                                                            std::int64_t order_id) {
  klisp::Journal journal = expect(klisp::Journal::create(), "Journal::create");
  klisp::BatchStepResult batch =
      expect(action.step_batch({text(user_id), integer(order_id)}, journal).result, "step_batch");
  if (batch.kind != klisp::StepKind::Commands) {
    return {};
  }
  return std::move(batch.commands);
}

struct DurableOutbox {
  std::string artifact_text;
  std::string journal_text;
  std::string cache_text;
  std::string pending_command;
  std::uint64_t fuel_spent = 0;
};

DurableOutbox start_checkout_until_first_command(const klisp::CompiledFn &action,
                                                 std::int64_t order_id, std::int64_t amount) {
  klisp::Journal journal = expect(klisp::Journal::create(), "Journal::create");
  klisp::IoCache cache = expect(klisp::IoCache::create(), "IoCache::create");
  klisp::StepOutcome step0 = action.step_cached({integer(order_id), integer(amount)}, journal, cache);
  klisp::StepResult step = expect(std::move(step0.result), "step_cached process_checkout");
  if (!step.command) {
    fail("expected suspended command");
  }
  return DurableOutbox{expect(action.to_artifact_text(), "to_artifact_text"),
                       expect(journal.to_text(), "journal to_text"),
                       expect(cache.to_text(), "cache to_text"), step.command->command.name,
                       step0.fuel_used};
}

void advance_to_audit(const klisp::CompiledFn &restored, const std::vector<klisp::Value> &args,
                      klisp::Journal &journal, klisp::IoCache &cache, std::uint64_t &spent,
                      bool audit_ack) {
  klisp::StepOutcome step1 = restored.step_cached(args, journal, cache, klisp::Limits(), spent);
  spent += step1.fuel_used;
  klisp::StepResult step = expect(std::move(step1.result), "step_cached after charge_card");
  if (!step.command || step.command->command.name != "record_audit") {
    fail("expected record_audit command after charge_card");
  }
  const klisp::Command &command = step.command->command;
  expect(journal.push(command.name, command.args, boolean(audit_ack)), "push record_audit");
}

using ChargeResponse = klisp::result<std::int64_t, std::string_view>;

std::string resume_checkout_from_outbox(const DurableOutbox &outbox, std::int64_t order_id,
                                        std::int64_t amount, const ChargeResponse &charge_response,
                                        bool audit_ack) {
  klisp::CompiledFn restored =
      expect(klisp::CompiledFn::from_artifact_text(outbox.artifact_text), "from_artifact_text");
  klisp::Journal journal = expect(klisp::Journal::from_text(outbox.journal_text), "journal");
  klisp::IoCache cache = expect(klisp::IoCache::from_text(outbox.cache_text), "cache");
  std::vector<klisp::Value> args = {integer(order_id), integer(amount)};
  if (charge_response) {
    expect(journal.push("charge_card", args, integer(*charge_response)), "push charge_card");
  } else {
    expect(journal.push_error("charge_card", args, charge_response.error()), "push_error");
  }
  std::uint64_t spent = outbox.fuel_spent;
  advance_to_audit(restored, args, journal, cache, spent, audit_ack);
  klisp::StepResult last =
      expect(restored.step_cached(args, journal, cache, klisp::Limits(), spent).result,
             "step_cached after record_audit");
  if (last.kind != klisp::StepKind::Done || !last.value ||
      last.value->kind() != klisp::ValueKind::Text) {
    fail("expected final text status");
  }
  return std::string(expect(last.value->as_text(), "status as text"));
}

std::string edn_args(const std::vector<klisp::Value> &args) {
  std::string rendered;
  for (const klisp::Value &arg : args) {
    rendered += " " + expect(arg.to_edn(), "to_edn");
  }
  return rendered;
}

void print_signatures(const klisp::Module &module) {
  std::string_view name = expect(module.name(), "module name");
  std::printf("1. Compiled module `%.*s` with public functions:\n", static_cast<int>(name.size()),
              name.data());
  for (const auto &[function_name, function] : expect(module.functions(), "functions")) {
    klisp::Signature signature = expect(function.signature(), "signature");
    std::string rendered = expect(signature.to_text(), "signature to_text");
    std::printf("   - %.*s : %s\n", static_cast<int>(function_name.size()), function_name.data(),
                rendered.c_str());
  }
}

void report_bad_source() {
  klisp::result<klisp::Module> rejected =
      klisp::declare_module(host_dialect(), "broken_engine", bad_module_source);
  if (rejected || rejected.error().kind() != klisp::ErrorKind::Diagnostic) {
    fail("expected a diagnostic for the bad source");
  }
  std::optional<klisp::Position> position = rejected.error().position();
  if (!position) {
    fail("expected the diagnostic to carry a position");
  }
  std::string_view message = rejected.error().message();
  std::printf("7. Rejected bad source of `broken_engine`: %.*s (line %" PRIu32 ", column %" PRIu32
              ")\n",
              static_cast<int>(message.size()), message.data(), position->line, position->column);
}

void run_demo() {
  klisp::Module module = compile_host_module();
  print_signatures(module);

  Policy policy = evaluate_order_policy(module, 200, true, 50000, 8192);
  std::printf("2. Policy check for (amount=200, vip=true): approved=%s, net_total=%" PRId64 "\n",
              policy.approved ? "true" : "false", policy.net_total);

  klisp::CompiledFn enrich = expect(module.get("enrich_order"), "get enrich_order");
  std::printf("3. Frontier command batch for `enrich_order`:\n");
  for (const klisp::IndexedCommand &cmd : collect_enrichment_batch(enrich, "usr-42", 1001)) {
    std::printf("   - step %zu: (%s%s)\n", cmd.index, cmd.command.name.c_str(),
                edn_args(cmd.command.args).c_str());
  }

  klisp::CompiledFn checkout = expect(module.get("process_checkout"), "get process_checkout");
  DurableOutbox outbox = start_checkout_until_first_command(checkout, 1001, policy.net_total);
  std::printf("4. Suspended `process_checkout` at `%s` (artifact=%zuB, cache=%zuB)\n",
              outbox.pending_command.c_str(), outbox.artifact_text.size(),
              outbox.cache_text.size());

  std::string ok_status = resume_checkout_from_outbox(outbox, 1001, policy.net_total,
                                                      ChargeResponse(std::int64_t{9001}), true);
  std::printf("5. Resumed from serialized outbox (payment succeeded) -> %s\n", ok_status.c_str());

  std::string err_status = resume_checkout_from_outbox(
      outbox, 1001, policy.net_total,
      ChargeResponse(klisp::unexpected<std::string_view>("card_declined")), true);
  std::printf("6. Resumed from serialized outbox (payment failed, caught by recover) -> %s\n",
              err_status.c_str());

  report_bad_source();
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
  std::fputs("host_app needs klisp-capi built with io, macros, modules and include\n", stderr);
  return EXIT_FAILURE;
}

#endif
