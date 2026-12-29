#include "check.hpp"

#include <string>
#include <vector>

using klisp::CallError;
using klisp::CompiledFn;
using klisp::ErrorKind;
using klisp::Value;

static const char *const greet_source =
    "(fn ^text [^text name ^int n] (if (> n 0) (str \"hi \" name) name))";

static void given_a_pure_function_when_declared_and_called_then_the_result_and_fuel_come_back() {
  CompiledFn greet = OK(klisp::declare("greet", greet_source));
  CHECK(OK(greet.name()) == "greet");
  CHECK(!OK(greet.expanded()).empty());
  klisp::CallOutcome outcome = greet.call({OK(Value::text("Ada")), OK(Value::integer(1))});
  CHECK(outcome.result.has_value());
  CHECK(OK(outcome.result.value().as_text()) == "hi Ada");
  CHECK(outcome.fuel_used > 0);
}

static void given_a_function_when_its_signature_is_read_then_params_return_and_effects_match() {
  CompiledFn greet = OK(klisp::declare("greet", greet_source));
  klisp::Signature signature = OK(greet.signature());
  CHECK(OK(signature.to_text()) == "(text, int) -> text");
  std::vector<klisp::Type> params = OK(signature.params());
  CHECK(params.size() == 2);
  CHECK(params[0].kind() == klisp::TypeKind::Text);
  CHECK(OK(signature.ret()).kind() == klisp::TypeKind::Text);
  CHECK(!OK(signature.ret_optional()));
  CHECK(!OK(signature.io()));
  CHECK(OK(signature.fails()).empty());
}

static void given_wrong_arguments_when_called_then_the_error_names_the_call_error_variant() {
  CompiledFn greet = OK(klisp::declare("greet", greet_source));
  klisp::CallOutcome arity = greet.call({OK(Value::text("Ada"))});
  CHECK(!arity.result);
  CHECK(arity.result.error().kind() == ErrorKind::Call);
  CHECK(arity.result.error().call_error() == CallError::Arity);
  CHECK(arity.fuel_used == 0);
  klisp::CallOutcome arg_type = greet.call({OK(Value::integer(1)), OK(Value::integer(1))});
  CHECK(arg_type.result.error().call_error() == CallError::ArgType);
  CHECK(!arg_type.result.error().message().empty());
}

static void given_a_program_that_fails_when_called_then_the_error_carries_the_failed_value() {
  CompiledFn refuse = OK(klisp::declare("refuse", "(fn ^int [^int n] (fail \"too big\"))"));
  klisp::CallOutcome outcome = refuse.call({OK(Value::integer(3))});
  CHECK(!outcome.result);
  const klisp::Error &error = outcome.result.error();
  CHECK(error.call_error() == CallError::Failed);
  std::optional<Value> failed = error.failed_value();
  CHECK(failed.has_value());
  CHECK(failed && OK(failed->as_text()) == "too big");
  CHECK(!klisp::Error(KLISP_STATUS_OK, nullptr).failed_value());
}

static void given_bad_source_when_declared_then_the_diagnostic_has_message_and_position() {
  auto declared = klisp::declare("broken", "(fn [x]\n  (+ x undefined_name))");
  CHECK(!declared);
  const klisp::Error &error = declared.error();
  CHECK(error.kind() == ErrorKind::Diagnostic);
  CHECK(error.call_error() == CallError::None);
  CHECK(!error.message().empty());
  std::optional<klisp::Position> position = error.position();
  CHECK(position.has_value());
  CHECK(position && position->line == 2);
  CHECK(!error.source().has_value());
}

#if defined(KLISP_FEATURE_MODULES)
static klisp::Dialect standard_dialect() {
  klisp::DialectBuilder builder = OK(klisp::DialectBuilder::create());
  OK(builder.with_standard_prelude());
  return OK(builder.build());
}

static void given_a_module_when_declared_then_its_functions_are_listed_by_name_and_callable() {
  klisp::Module module = OK(klisp::declare_module(
      standard_dialect(), "math",
      "(def double (fn ^int [^int x] (* x 2)))\n(def inc (fn ^int [^int x] (+ x 1)))"));
  CHECK(OK(module.name()) == "math");
  CHECK(OK(module.size()) == 2);
  auto functions = OK(module.functions());
  CHECK(functions.size() == 2);
  CHECK(functions[0].first == "double");
  CHECK(functions[1].first == "inc");
  CompiledFn twice = OK(module.get("double"));
  CHECK(OK(twice.call({OK(Value::integer(21))}).result.value().as_int()) == 42);
  auto missing = module.get("absent");
  CHECK(!missing);
  CHECK(missing.error().kind() == ErrorKind::InvalidArgument);
}

static void given_helpers_when_declared_with_them_then_the_target_calls_them_and_errors_name_them() {
  klisp::Dialect dialect = standard_dialect();
  CompiledFn target = OK(klisp::declare_with_helpers(
      dialect, "total", "(fn ^int [^int x] (helper x))",
      {{"helper", "(fn [x] (+ x 10))"}}));
  CHECK(OK(target.call({OK(Value::integer(5))}).result.value().as_int()) == 15);
  auto broken = klisp::declare_with_helpers(dialect, "total", "(fn ^int [^int x] (helper x))",
                                            {{"helper", "(fn [x]\n  (+ x \"one\"))"}});
  CHECK(!broken);
  CHECK(broken.error().kind() == ErrorKind::Diagnostic);
  CHECK(broken.error().source() == std::optional<std::string_view>("helper"));
}

static void given_extern_fn_when_compiled_serialized_and_linked_in_cpp_then_it_calls_and_guards() {
  klisp::Dialect dialect = standard_dialect();
  CompiledFn helper = OK(klisp::declare_with(dialect, "helper", "(fn ^int [^int x] (* x 2))"));
  CHECK(helper.is_linked());
  CHECK(OK(helper.extern_count()) == 0);
  klisp::Signature helper_sig = OK(helper.signature());

  CompiledFn caller = OK(klisp::declare_with_externs(
      dialect, "caller", "(fn ^int [^int x] (+ (helper x) 1))",
      [&](std::string_view sym) -> klisp::result<std::optional<klisp::Signature>, std::string> {
        if (sym == "helper") {
          return std::optional<klisp::Signature>(OK(helper.signature()));
        }
        return std::optional<klisp::Signature>();
      }));
  CHECK(!caller.is_linked());
  CHECK(OK(caller.extern_count()) == 1);
  CHECK(OK(caller.extern_name(0)) == "helper");
  CHECK(OK(OK(caller.extern_signature(0)).to_text()) == OK(helper_sig.to_text()));

  std::string artifact = OK(caller.try_to_artifact_text());
  CHECK(artifact.find(":externs") != std::string::npos);

  CompiledFn restored = OK(CompiledFn::from_artifact_text_with_dialect(dialect, artifact));
  CHECK(!restored.is_linked());

  auto resolver =
      [&](std::string_view sym) -> klisp::result<std::optional<CompiledFn>, std::string> {
    if (sym == "helper") {
      return std::optional<CompiledFn>(helper);
    }
    return std::optional<CompiledFn>();
  };

  CompiledFn linked_single = OK(restored.link(resolver));
  CHECK(linked_single.is_linked());
  CHECK(OK(linked_single.call({OK(Value::integer(20))}).result).as_int().value() == 41);

  auto linked_artifact = linked_single.try_to_artifact_text();
  CHECK(!linked_artifact);
  CHECK(linked_artifact.error().kind() == ErrorKind::Artifact);

  klisp::Linker linker = OK(klisp::Linker::create());
  OK(linker.add("caller", restored));
  OK(linker.add("helper", helper));
  klisp::LinkedBundle bundle = OK(linker.link(resolver));
  CHECK(OK(bundle.size()) == 2);
  CompiledFn bundled_caller = OK(bundle.get("caller"));
  CHECK(OK(bundled_caller.call({OK(Value::integer(10))}).result).as_int().value() == 21);

  auto missing = restored.link(
      [](std::string_view) -> klisp::result<std::optional<CompiledFn>, std::string> {
        return std::optional<CompiledFn>();
      });
  CHECK(!missing);
  CHECK(missing.error().kind() == ErrorKind::Link);
}
#endif

static void given_a_dialect_with_a_command_when_a_function_uses_it_then_its_signature_has_io() {
  klisp::DialectBuilder builder = OK(klisp::DialectBuilder::create());
  OK(builder.command("db/get", {OK(klisp::Type::integer())}, OK(klisp::Type::text())));
  CHECK(!builder.command("", {}, OK(klisp::Type::text())));
  klisp::Dialect dialect = OK(builder.build());
  CompiledFn lookup = OK(klisp::declare_with(dialect, "lookup", "(fn [^int id] (db/get id))"));
  klisp::Signature signature = OK(lookup.signature());
  CHECK(OK(signature.io()));
  CHECK(OK(signature.to_text()) == "(int) -> text ! {io}");
  klisp::CallOutcome outcome = lookup.call({OK(Value::integer(1))});
  CHECK(!outcome.result);
  CHECK(outcome.result.error().call_error() == CallError::Body);
  CHECK(outcome.result.error().message() == "IO function must be run with step");
}

static void given_names_queries_when_run_then_builtins_special_forms_and_free_symbols_list() {
  std::vector<std::string> builtins = OK(klisp::builtin_names());
  CHECK(!builtins.empty());
  std::vector<std::string> forms = OK(klisp::special_forms());
  CHECK(!forms.empty());
  klisp::Dialect plain = OK(OK(klisp::DialectBuilder::create()).build());
  std::vector<std::string> unbound = OK(klisp::free_symbols(plain, "(fn [x] (helper (other x)))"));
  CHECK(unbound == (std::vector<std::string>{"helper", "other"}));
  CHECK(!klisp::free_symbols(plain, "(fn [x"));
}

static void given_a_declaration_when_inspected_then_head_positions_and_length_are_reported() {
  std::string source = "(defsyntax twice ([?x] (+ ?x ?x)))\n(fn [x] (twice x))";
  klisp::FormInfo info = OK(klisp::inspect_form(source));
  CHECK(info.head == std::optional<std::string>("fn"));
  CHECK(info.head_pos.line == 2 && info.head_pos.column == 2);
  CHECK(info.form_pos.line == 2 && info.form_pos.column == 1);
  CHECK(info.has_defsyntax);
  CHECK(info.byte_len == source.size());
  CHECK(OK(klisp::scan_balanced_form("(a \"(\" b) rest", 100, 100)) == 9);
  auto unclosed = klisp::scan_balanced_form("(a b", 100, 100);
  CHECK(!unclosed);
  CHECK(unclosed.error().kind() == ErrorKind::Diagnostic);
  CHECK(unclosed.error().position().has_value());
}

static void given_a_pure_function_when_batch_called_then_results_and_errors_match() {
  CompiledFn add = OK(klisp::declare("add", "(fn ^int [^int a ^int b] (+ a b))"));

  klisp::BatchCallOutcome empty = add.call_batch({});
  CHECK(empty.result.has_value());
  CHECK(empty.result.value().empty());
  CHECK(empty.total_fuel_used == 0);

  std::vector<std::vector<Value>> rows = {
      {OK(Value::integer(1)), OK(Value::integer(2))},
      {OK(Value::integer(10)), OK(Value::integer(20))},
      {OK(Value::integer(-5)), OK(Value::integer(8))},
  };
  klisp::BatchCallOutcome batch = add.call_batch(rows);
  CHECK(batch.result.has_value());
  CHECK(batch.result.value().size() == 3);
  CHECK(OK(batch.result.value()[0].as_int()) == 3);
  CHECK(OK(batch.result.value()[1].as_int()) == 30);
  CHECK(OK(batch.result.value()[2].as_int()) == 3);
  CHECK(batch.failed_row == 0);
  CHECK(batch.total_fuel_used > 0);

  std::vector<std::vector<Value>> bad_rows = {
      {OK(Value::integer(1)), OK(Value::integer(2))},
      {OK(Value::integer(3)), OK(Value::text("nope"))},
      {OK(Value::integer(5)), OK(Value::integer(6))},
  };
  klisp::BatchCallOutcome failed = add.call_batch(bad_rows);
  CHECK(!failed.result);
  CHECK(failed.failed_row == 1);
  CHECK(failed.result.error().call_error() == CallError::ArgType);
  CHECK(failed.total_fuel_used > 0);

  klisp::BatchCallAllOutcome all = add.call_batch_all(bad_rows);
  CHECK(all.result.has_value());
  CHECK(all.result.value().size() == 3);
  CHECK(all.result.value()[0].has_value());
  CHECK(OK(all.result.value()[0].value().as_int()) == 3);
  CHECK(!all.result.value()[1]);
  CHECK(all.result.value()[1].error().call_error() == CallError::ArgType);
  CHECK(all.result.value()[2].has_value());
  CHECK(OK(all.result.value()[2].value().as_int()) == 11);
  CHECK(all.total_fuel_used > 0);

  std::vector<std::vector<Value>> ragged = {
      {OK(Value::integer(1)), OK(Value::integer(2))},
      {OK(Value::integer(3))},
  };
  klisp::BatchCallOutcome ragged_res = add.call_batch(ragged);
  CHECK(!ragged_res.result);
  CHECK(ragged_res.result.error().kind() == ErrorKind::InvalidArgument);
}

int main() {
  RUN(given_a_pure_function_when_declared_and_called_then_the_result_and_fuel_come_back);
  RUN(given_a_pure_function_when_batch_called_then_results_and_errors_match);
  RUN(given_a_function_when_its_signature_is_read_then_params_return_and_effects_match);
  RUN(given_wrong_arguments_when_called_then_the_error_names_the_call_error_variant);
  RUN(given_a_program_that_fails_when_called_then_the_error_carries_the_failed_value);
  RUN(given_bad_source_when_declared_then_the_diagnostic_has_message_and_position);
#if defined(KLISP_FEATURE_MODULES)
  RUN(given_a_module_when_declared_then_its_functions_are_listed_by_name_and_callable);
  RUN(given_helpers_when_declared_with_them_then_the_target_calls_them_and_errors_name_them);
  RUN(given_extern_fn_when_compiled_serialized_and_linked_in_cpp_then_it_calls_and_guards);
#endif
  RUN(given_a_dialect_with_a_command_when_a_function_uses_it_then_its_signature_has_io);
  RUN(given_names_queries_when_run_then_builtins_special_forms_and_free_symbols_list);
  RUN(given_a_declaration_when_inspected_then_head_positions_and_length_are_reported);
  return check::finish("declare");
}
