#include "check.hpp"

#include <cmath>
#include <string>
#include <vector>

using klisp::Value;
using klisp::ValueKind;

static Value nested_rows() {
  Value score = OK(Value::floating(0.5));
  Value user = OK(Value::record({
      {"id", OK(Value::integer(7))},
      {"name", OK(Value::text("Ada"))},
      {"tags", OK(Value::set({OK(Value::text("admin")), OK(Value::text("ops"))}))},
      {"score", OK(Value::some(score))},
      {"shape", OK(Value::variant("Shape", "Circle", score))},
  }));
  return OK(Value::list({user, user}));
}

static void given_scalars_when_built_then_each_reads_back_its_kind_and_payload() {
  Value number = OK(Value::integer(-42));
  CHECK(number.kind() == ValueKind::Int);
  CHECK(OK(number.as_int()) == -42);
  Value ratio = OK(Value::floating(2.5));
  CHECK(ratio.kind() == ValueKind::Float);
  CHECK(OK(ratio.as_float()) == 2.5);
  Value flag = OK(Value::boolean(true));
  CHECK(flag.kind() == ValueKind::Bool);
  CHECK(OK(flag.as_bool()));
  Value greeting = OK(Value::text("hi Ada"));
  CHECK(greeting.kind() == ValueKind::Text);
  CHECK(OK(greeting.as_text()) == "hi Ada");
  Value letter = OK(Value::character("\xc3\xa9"));
  CHECK(letter.kind() == ValueKind::Char);
  CHECK(OK(letter.as_char()) == "\xc3\xa9");
  std::vector<std::uint8_t> raw = {0x00, 0x01, 0x7f, 0xff};
  Value blob = OK(Value::bytes(raw));
  CHECK(blob.kind() == ValueKind::Bytes);
  auto view = OK(blob.as_bytes());
  CHECK(view.bytes_len == raw.size());
  CHECK(view.bytes[0] == 0x00 && view.bytes[3] == 0xff);
  Value empty_blob = OK(Value::bytes(nullptr, 0));
  CHECK(empty_blob.kind() == ValueKind::Bytes);
  CHECK(OK(empty_blob.as_bytes()).bytes_len == 0);
  CHECK(OK(Value::unit()).kind() == ValueKind::Unit);
  Value none = OK(Value::none());
  CHECK(none.kind() == ValueKind::Option);
  CHECK(!OK(none.is_some()));
}

static void given_nested_rows_when_read_then_items_fields_options_and_variants_match() {
  Value rows = nested_rows();
  CHECK(rows.kind() == ValueKind::List);
  CHECK(OK(rows.size()) == 2);
  Value user = OK(rows.item(1));
  CHECK(user.kind() == ValueKind::Record);
  CHECK(OK(user.field_name(0)) == "id");
  CHECK(OK(OK(user.field("id")).as_int()) == 7);
  Value maybe = OK(user.field("score"));
  CHECK(OK(maybe.is_some()));
  CHECK(OK(OK(maybe.some_value()).as_float()) == 0.5);
  Value shape = OK(user.field("shape"));
  CHECK(shape.kind() == ValueKind::Variant);
  CHECK(OK(shape.enum_name()) == "Shape");
  CHECK(OK(shape.tag()) == "Circle");
  CHECK(OK(shape.has_payload()));
  CHECK(OK(OK(shape.payload()).as_float()) == 0.5);
  Value tags = OK(user.field("tags"));
  CHECK(tags.kind() == ValueKind::Set);
  CHECK(OK(OK(tags.item(1)).as_text()) == "ops");
}

static void given_a_map_and_a_tuple_when_read_then_entries_and_items_come_in_key_order() {
  Value table = OK(Value::map({
      {OK(Value::text("b")), OK(Value::integer(2))},
      {OK(Value::text("a")), OK(Value::integer(1))},
  }));
  CHECK(table.kind() == ValueKind::Map);
  CHECK(OK(table.size()) == 2);
  auto first = OK(table.entry(0));
  CHECK(OK(first.first.as_text()) == "a");
  CHECK(OK(first.second.as_int()) == 1);
  Value pair = OK(Value::tuple({OK(Value::integer(1)), OK(Value::text("x"))}));
  CHECK(pair.kind() == ValueKind::Tuple);
  CHECK(OK(OK(pair.item(1)).as_text()) == "x");
  Value tagless = OK(Value::variant("Event", "Pending"));
  CHECK(!OK(tagless.has_payload()));
}

static void given_nested_rows_when_written_as_edn_and_read_back_then_the_text_is_stable() {
  std::string edn = OK(nested_rows().to_edn());
  CHECK(!edn.empty());
  Value read = OK(Value::from_edn(edn));
  CHECK(OK(read.to_edn()) == edn);
  Value bounded = OK(Value::from_edn_with("[1 2]", 5));
  CHECK(OK(bounded.size()) == 2);
}

static void given_invalid_input_when_building_values_then_each_is_refused_with_an_error() {
  auto bad_text = Value::text(std::string_view("\xff", 1));
  CHECK(!bad_text);
  CHECK(bad_text.error().kind() == klisp::ErrorKind::InvalidArgument);
  CHECK(bad_text.error().message() == "text is not valid UTF-8");
  CHECK(!Value::floating(std::nan("")));
  CHECK(!Value::character("ab"));
  CHECK(!Value::tuple({OK(Value::integer(1))}));
  CHECK(!Value::map({{OK(Value::unit()), OK(Value::integer(1))}}));
  auto unclosed = Value::from_edn("(1 2");
  CHECK(!unclosed);
  CHECK(unclosed.error().kind() == klisp::ErrorKind::ValueText);
  CHECK(!Value::from_edn_with("[[[1]]]", 6));
  CHECK(!Value::from_edn("#_ 1 2"));
}

static void given_a_value_of_another_kind_when_read_with_the_wrong_accessor_then_it_fails() {
  Value number = OK(Value::integer(1));
  auto text = number.as_text();
  CHECK(!text);
  CHECK(text.error().kind() == klisp::ErrorKind::InvalidArgument);
  CHECK(!number.item(0));
  CHECK(!OK(Value::list({})).item(0));
}

static void given_dyn_and_result_values_when_built_and_inspected_then_round_trip_and_errors_match() {
  Value d = OK(Value::dyn_from_json(R"({"b":[1,true,null],"a":"hi"})"));
  CHECK(d.kind() == ValueKind::Dyn);
  CHECK(OK(d.dyn_to_json()) == R"({"a":"hi","b":[1,true,null]})");

  Value bounded = OK(Value::dyn_from_json_with("[[1]]", 16, 4));
  CHECK(bounded.kind() == ValueKind::Dyn);

  auto malformed = Value::dyn_from_json("{bad");
  CHECK(!malformed && malformed.error().kind() == klisp::ErrorKind::ValueText);
  auto too_deep = Value::dyn_from_json_with("[[[1]]]", 64, 2);
  CHECK(!too_deep && too_deep.error().kind() == klisp::ErrorKind::ValueText);
  auto bad_utf8 = Value::dyn_from_json(std::string_view("\xff", 1));
  CHECK(!bad_utf8 && bad_utf8.error().kind() == klisp::ErrorKind::InvalidArgument);

  Value ok_v = OK(Value::ok(OK(Value::integer(42))));
  CHECK(ok_v.kind() == ValueKind::Result);
  CHECK(OK(ok_v.is_ok()));
  CHECK(OK(OK(ok_v.result_payload()).as_int()) == 42);

  Value err_v = OK(Value::err(OK(Value::text("boom"))));
  CHECK(err_v.kind() == ValueKind::Result);
  CHECK(!OK(err_v.is_ok()));
  CHECK(OK(OK(err_v.result_payload()).as_text()) == "boom");

  CHECK(!OK(Value::integer(1)).dyn_to_json());
  CHECK(!OK(Value::integer(1)).is_ok());
  CHECK(!OK(Value::integer(1)).result_payload());
}

int main() {
  RUN(given_scalars_when_built_then_each_reads_back_its_kind_and_payload);
  RUN(given_nested_rows_when_read_then_items_fields_options_and_variants_match);
  RUN(given_a_map_and_a_tuple_when_read_then_entries_and_items_come_in_key_order);
  RUN(given_nested_rows_when_written_as_edn_and_read_back_then_the_text_is_stable);
  RUN(given_invalid_input_when_building_values_then_each_is_refused_with_an_error);
  RUN(given_a_value_of_another_kind_when_read_with_the_wrong_accessor_then_it_fails);
  RUN(given_dyn_and_result_values_when_built_and_inspected_then_round_trip_and_errors_match);
  return check::finish("values");
}
