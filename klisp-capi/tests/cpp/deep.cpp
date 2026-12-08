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

int main() {
  RUN(given_a_value_nested_to_the_default_max_nesting_when_encoded_decoded_and_dropped_then_it_round_trips);
  RUN(given_text_past_the_default_max_nesting_when_read_then_it_round_trips);
  RUN(given_text_nested_a_hundred_thousand_deep_when_read_written_and_freed_then_it_round_trips);
  RUN(given_a_value_nested_to_the_default_max_nesting_when_offered_as_a_map_key_or_set_item_then_it_is_refused);
  RUN(given_values_as_deep_as_a_declaration_can_type_when_passed_and_compared_in_klisp_then_equality_holds);
  RUN(given_recursion_to_the_default_max_depth_when_called_then_it_returns_and_one_more_level_fails);
  RUN(given_source_nested_to_the_default_max_nesting_when_declared_and_called_then_it_runs);
  return check::finish("deep");
}
