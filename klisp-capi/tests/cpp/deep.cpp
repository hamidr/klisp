#include "check.hpp"

#include <cstddef>
#include <cstdint>
#include <string>
#include <vector>

using klisp::CallError;
using klisp::CompiledFn;
using klisp::ErrorKind;
using klisp::Value;

constexpr std::size_t typed_kinds = 5;
constexpr std::size_t all_kinds = 6;

static Value wrap(const Value &inner, std::size_t level, std::size_t kinds) {
  switch (level % kinds) {
  case 0:
    return OK(Value::list({inner}));
  case 1:
    return OK(Value::record({{"inner", inner}}));
  case 2:
    return OK(Value::some(inner));
  case 3:
    return OK(Value::tuple({OK(Value::integer(static_cast<std::int64_t>(level))), inner}));
  case 4:
    return OK(Value::map({{OK(Value::text("k")), inner}}));
  default:
    return OK(Value::variant("Shape", "Box", inner));
  }
}

static std::string wrap_type(const std::string &inner, std::size_t level) {
  switch (level % typed_kinds) {
  case 0:
    return "(list " + inner + ")";
  case 1:
    return "{:inner " + inner + "}";
  case 2:
    return "(option " + inner + ")";
  case 3:
    return "[int " + inner + "]";
  default:
    return "(map text " + inner + ")";
  }
}

static Value nested(std::size_t levels, std::size_t kinds, std::int64_t core) {
  Value value = OK(Value::integer(core));
  for (std::size_t level = 0; level < levels; ++level) {
    value = wrap(value, level, kinds);
  }
  return value;
}

static std::string nested_type(std::size_t levels) {
  std::string type = "int";
  for (std::size_t level = 0; level < levels; ++level) {
    type = wrap_type(type, level);
  }
  return type;
}

static std::string nested_calls(std::size_t levels) {
  std::string body = "x";
  for (std::size_t level = 0; level < levels; ++level) {
    body = "(+ 1 " + body + ")";
  }
  return "(fn ^int [^int x] " + body + ")";
}

static CompiledFn depth() {
  return OK(klisp::declare("depth", "(fn ^int [^int n] (if (= n 0) 0 (+ 1 (depth (- n 1)))))"));
}

static void given_a_value_nested_to_the_default_max_nesting_when_encoded_decoded_and_dropped_then_it_round_trips() {
  Value deep = nested(KLISP_DEFAULT_MAX_NESTING, all_kinds, 7);
  std::string edn = OK(deep.to_edn());
  Value read = OK(Value::from_edn(edn));
  CHECK(OK(read.to_edn()) == edn);
  CHECK(OK(nested(KLISP_DEFAULT_MAX_NESTING, all_kinds, 8).to_edn()) != edn);
}

static void given_text_past_the_default_max_nesting_when_read_then_it_round_trips() {
  std::string edn = OK(nested(KLISP_DEFAULT_MAX_NESTING + 1, all_kinds, 7).to_edn());
  CHECK(OK(OK(Value::from_edn(edn)).to_edn()) == edn);
}

static void given_text_nested_a_hundred_thousand_deep_when_read_written_and_freed_then_it_round_trips() {
  std::size_t levels = 100000;
  std::string edn = std::string(levels, '[') + "1" + std::string(levels, ']');
  CHECK(!Value::from_edn(edn));
  Value read = OK(Value::from_edn_with(edn, edn.size()));
  CHECK(OK(read.to_edn()) == edn);
}

static void given_a_value_nested_to_the_default_max_nesting_when_offered_as_a_map_key_or_set_item_then_it_is_refused() {
  Value deep = nested(KLISP_DEFAULT_MAX_NESTING, all_kinds, 7);
  Value text = OK(Value::text("k"));
  auto keyed = Value::map({{text, deep}, {deep, text}});
  CHECK(!keyed);
  CHECK(keyed.error().kind() == ErrorKind::InvalidArgument);
  auto items = Value::set({text, deep});
  CHECK(!items);
  CHECK(items.error().kind() == ErrorKind::InvalidArgument);
  Value valued = OK(Value::map({{text, deep}, {OK(Value::text("j")), deep}}));
  std::string edn = OK(valued.to_edn());
  CHECK(OK(OK(valued.entry(1)).second.to_edn()) == OK(deep.to_edn()));
  CHECK(OK(OK(Value::from_edn(edn)).to_edn()) == edn);
}

static void given_values_as_deep_as_a_declaration_can_type_when_passed_and_compared_in_klisp_then_equality_holds() {
  std::size_t levels = KLISP_DEFAULT_MAX_NESTING - 2;
  std::string type = nested_type(levels);
  CompiledFn same =
      OK(klisp::declare("same", "(fn ^bool [^" + type + " a ^" + type + " b] (= a b))"));
  CompiledFn echo = OK(klisp::declare("echo", "(fn ^" + type + " [^" + type + " a] a)"));
  Value deep = nested(levels, typed_kinds, 7);
  Value echoed = OK(echo.call({deep}).result);
  CHECK(OK(echoed.to_edn()) == OK(deep.to_edn()));
  CHECK(OK(OK(same.call({deep, echoed}).result).as_bool()));
  CHECK(!OK(OK(same.call({deep, nested(levels, typed_kinds, 8)}).result).as_bool()));
  std::string deeper = nested_type(levels + 1);
  auto refused = klisp::declare("echo", "(fn ^" + deeper + " [^" + deeper + " a] a)");
  CHECK(!refused);
  CHECK(refused.error().kind() == ErrorKind::Diagnostic);
}

static void given_recursion_to_the_default_max_depth_when_called_then_it_returns_and_one_more_level_fails() {
  std::int64_t deepest = KLISP_DEFAULT_MAX_DEPTH - 1;
  CHECK(OK(OK(depth().call({OK(Value::integer(deepest))}).result).as_int()) == deepest);
  klisp::CallOutcome outcome = depth().call({OK(Value::integer(deepest + 1))});
  CHECK(!outcome.result);
  CHECK(outcome.result.error().call_error() == CallError::Body);
  CHECK(outcome.result.error().message().find("recursion too deep") != std::string_view::npos);
}

static void given_source_nested_to_the_default_max_nesting_when_declared_and_called_then_it_runs() {
  std::size_t levels = KLISP_DEFAULT_MAX_NESTING - 1;
  CompiledFn sum = OK(klisp::declare("sum", nested_calls(levels)));
  Value result = OK(sum.call({OK(Value::integer(1))}).result);
  CHECK(OK(result.as_int()) == static_cast<std::int64_t>(levels) + 1);
  auto refused = klisp::declare("sum", nested_calls(levels + 1));
  CHECK(!refused);
  CHECK(refused.error().kind() == ErrorKind::Diagnostic);
}

static klisp::Limits high_fuel_limits() {
  klisp::Limits limits = OK(klisp::Limits::create());
  OK(limits.set_fuel(10000000));
  return limits;
}

static void given_a_deep_let_chain_when_declared_serialized_called_and_dropped_then_it_answers() {
  constexpr std::size_t bindings = 5000;
  std::string source;
  source.reserve(bindings * 10 + 32);
  source += "(fn [] (let [a 1";
  for (std::size_t i = 1; i < bindings; ++i) {
    source += " a [a 0]";
  }
  source += "] a))";
  CompiledFn fn = OK(klisp::declare("let_5000", source));
  std::string artifact = OK(fn.to_artifact_text());
  CompiledFn restored = OK(CompiledFn::from_artifact_text_with(artifact, artifact.size()));
  CHECK(OK(restored.to_artifact_text()) == artifact);
  Value out = OK(restored.call({}, high_fuel_limits()).result);
  CHECK(out.kind() == klisp::ValueKind::Tuple);
}

#if defined(KLISP_FEATURE_MODULES)
static void given_a_deep_deftype_alias_chain_when_declared_serialized_called_and_dropped_then_it_answers() {
  constexpr std::size_t levels = 5000;
  std::string source;
  source.reserve(levels * 28 + 64);
  for (std::size_t i = 0; i < levels; ++i) {
    source += "(deftype A" + std::to_string(i) + " (list A" + std::to_string(i + 1) + "))\n";
  }
  source += "(deftype A" + std::to_string(levels) + " int)\n";
  source += "(def f (fn ^A0 [^A0 x] x))";

  klisp::DialectBuilder builder = OK(klisp::DialectBuilder::create());
  OK(builder.with_source_limits(source.size(), KLISP_DEFAULT_MAX_NESTING));
  OK(builder.with_type_limits(levels * 4));
  klisp::Dialect dialect = OK(builder.build());
  klisp::Module mod = OK(klisp::declare_module(dialect, "alias_deep", source));
  CompiledFn fn = OK(mod.get("f"));
  std::string artifact = OK(fn.to_artifact_text());
  CompiledFn restored = OK(CompiledFn::from_artifact_text_with(artifact, artifact.size()));
  CHECK(OK(restored.to_artifact_text()) == artifact);

  Value arg = OK(Value::integer(7));
  for (std::size_t i = 0; i < levels; ++i) {
    arg = OK(Value::list({arg}));
  }
  Value out = OK(restored.call({arg}, high_fuel_limits()).result);
  CHECK(OK(out.to_edn()) == OK(arg.to_edn()));
}

static void given_a_24_step_alias_doubling_chain_when_declared_then_it_is_refused() {
  std::string source = "(deftype A0 int)\n";
  for (std::size_t i = 1; i <= 24; ++i) {
    std::string prev = "A" + std::to_string(i - 1);
    source += "(deftype A" + std::to_string(i) + " [" + prev + " " + prev + "])\n";
  }
  source += "(def f (fn ^A24 [^A24 x] x))";
  klisp::Dialect dialect = OK(OK(klisp::DialectBuilder::create()).build());
  auto refused = klisp::declare_module(dialect, "double_24", source);
  CHECK(!refused);
  CHECK(refused.error().kind() == ErrorKind::Diagnostic);
  CHECK(refused.error().message().find("maximum type nodes") != std::string_view::npos);
}
#endif

#if defined(KLISP_FEATURE_INCLUDE)
static void given_a_deep_include_chain_when_declared_called_and_dropped_then_it_answers() {
  constexpr std::size_t levels = 5000;
  klisp::DialectBuilder builder = OK(klisp::DialectBuilder::create());
  OK(builder.with_source_limits(levels * 64, KLISP_DEFAULT_MAX_NESTING));
  OK(builder.with_loader([](std::string_view name) -> klisp::result<std::string, std::string> {
    if (name.size() <= 7 || name[0] != 'm' || name.substr(name.size() - 6) != ".klisp") {
      return klisp::unexpected<std::string>("unknown include");
    }
    std::size_t idx = 0;
    for (std::size_t i = 1; i < name.size() - 6; ++i) {
      char c = name[i];
      if (c < '0' || c > '9') {
        return klisp::unexpected<std::string>("bad include index");
      }
      idx = idx * 10 + static_cast<std::size_t>(c - '0');
    }
    if (idx + 1 < levels) {
      return std::string("(include \"m" + std::to_string(idx + 1) + ".klisp\")");
    }
    return std::string("(deftype Leaf int)");
  }));
  klisp::Dialect dialect = OK(builder.build());
  CompiledFn fn = OK(
      klisp::declare_with(dialect, "inc_deep", "(include \"m0.klisp\") (fn ^Leaf [^Leaf x] (+ x 1))"));
  Value out = OK(fn.call({OK(Value::integer(41))}).result);
  CHECK(OK(out.as_int()) == 42);
}
#endif

static void given_a_deep_pattern_artifact_when_restored_and_called_then_it_matches() {
  constexpr std::size_t levels = 100000;
  CompiledFn base = OK(klisp::declare("pat_100k", "(fn ^int [^int x] (match x _ 1))"));
  std::string artifact = OK(base.to_artifact_text());

  std::string deep_rule;
  deep_rule.reserve(levels * 10 + 16);
  for (std::size_t i = 0; i < levels; ++i) {
    deep_rule += "[\"some\" ";
  }
  deep_rule += "[\"wild\"]";
  deep_rule.append(levels, ']');

  std::string deep_type;
  deep_type.reserve(levels * 12 + 8);
  for (std::size_t i = 0; i < levels; ++i) {
    deep_type += "[\"option\" ";
  }
  deep_type += "\"int\"";
  deep_type.append(levels, ']');

  std::size_t params_pos = artifact.find(":params [\"int\"]");
  CHECK(params_pos != std::string::npos);
  artifact.replace(params_pos, std::string_view(":params [\"int\"]").size(),
                   ":params [" + deep_type + "]");

  std::size_t wild_pos = artifact.find("[\"wild\"]");
  CHECK(wild_pos != std::string::npos);
  artifact.replace(wild_pos, std::string_view("[\"wild\"]").size(), deep_rule);

  CompiledFn restored = OK(CompiledFn::from_artifact_text_with(artifact, artifact.size()));
  CHECK(OK(restored.to_artifact_text()) == artifact);

  Value arg = OK(Value::integer(42));
  for (std::size_t i = 0; i < levels; ++i) {
    arg = OK(Value::some(arg));
  }
  Value out = OK(restored.call({arg}, high_fuel_limits()).result);
  CHECK(OK(out.as_int()) == 1);
}

#if defined(KLISP_FEATURE_IO)
static void given_a_100k_deep_journal_when_round_tripped_then_it_matches() {
  constexpr std::size_t levels = 100000;
  std::string edn = std::string(levels, '[') + "1" + std::string(levels, ']');
  Value deep = OK(Value::from_edn_with(edn, edn.size()));
  klisp::Journal journal = OK(klisp::Journal::create());
  OK(journal.push("cmd/ok", {deep}, deep));
  OK(journal.push_failed("cmd/fail", {deep}, deep));
  std::string text = OK(journal.to_text());
  klisp::Journal restored = OK(klisp::Journal::from_text_with(text, text.size()));
  CHECK(OK(restored.to_text()) == text);
}

static void given_a_deep_io_cache_when_round_tripped_and_resumed_then_it_returns_the_value() {
  klisp::DialectBuilder builder = OK(klisp::DialectBuilder::create());
  klisp::Type integer = OK(klisp::Type::integer());
  OK(builder.command("ping", {integer}, integer));
  klisp::Dialect dialect = OK(builder.build());
  CompiledFn fn = OK(klisp::declare_with(
      dialect, "suspend_deep",
      "(fn ^int [^text s] (let [h (fold (fn [_ acc] (fn [y] (acc y))) (fn [y] (+ y 0)) (chars s)) _ (ping 1)] (if true 42 (h 0))))"));
  Value input = OK(Value::text(std::string(10000, 'a')));
  klisp::Journal journal = OK(klisp::Journal::create());
  klisp::IoCache cache = OK(klisp::IoCache::create());
  klisp::StepResult step = OK(fn.step_cached({input}, journal, cache, high_fuel_limits()).result);
  CHECK(step.kind == klisp::StepKind::Command);

  std::string cache_text = OK(cache.to_text());
  klisp::IoCache restored = OK(klisp::IoCache::from_text_with(cache_text, cache_text.size()));
  CHECK(OK(restored.to_text()) == cache_text);

  OK(journal.push("ping", {OK(Value::integer(1))}, OK(Value::integer(2))));
  klisp::StepResult done = OK(fn.step_cached({input}, journal, restored, high_fuel_limits()).result);
  CHECK(done.kind == klisp::StepKind::Done);
  CHECK(done.value.has_value());
  CHECK(OK(done.value->as_int()) == 42);
}
#endif

int main() {
  RUN(given_a_value_nested_to_the_default_max_nesting_when_encoded_decoded_and_dropped_then_it_round_trips);
  RUN(given_text_past_the_default_max_nesting_when_read_then_it_round_trips);
  RUN(given_text_nested_a_hundred_thousand_deep_when_read_written_and_freed_then_it_round_trips);
  RUN(given_a_value_nested_to_the_default_max_nesting_when_offered_as_a_map_key_or_set_item_then_it_is_refused);
  RUN(given_values_as_deep_as_a_declaration_can_type_when_passed_and_compared_in_klisp_then_equality_holds);
  RUN(given_recursion_to_the_default_max_depth_when_called_then_it_returns_and_one_more_level_fails);
  RUN(given_source_nested_to_the_default_max_nesting_when_declared_and_called_then_it_runs);
  RUN(given_a_deep_let_chain_when_declared_serialized_called_and_dropped_then_it_answers);
#if defined(KLISP_FEATURE_MODULES)
  RUN(given_a_deep_deftype_alias_chain_when_declared_serialized_called_and_dropped_then_it_answers);
  RUN(given_a_24_step_alias_doubling_chain_when_declared_then_it_is_refused);
#endif
#if defined(KLISP_FEATURE_INCLUDE)
  RUN(given_a_deep_include_chain_when_declared_called_and_dropped_then_it_answers);
#endif
  RUN(given_a_deep_pattern_artifact_when_restored_and_called_then_it_matches);
#if defined(KLISP_FEATURE_IO)
  RUN(given_a_100k_deep_journal_when_round_tripped_then_it_matches);
  RUN(given_a_deep_io_cache_when_round_tripped_and_resumed_then_it_returns_the_value);
#endif
  return check::finish("deep");
}
