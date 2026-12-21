#include "check.hpp"

#include <optional>
#include <string>

using klisp::KeyKind;
using klisp::Type;
using klisp::TypeKind;

static Type users_by_name() {
  Type integer = OK(Type::integer());
  Type text = OK(Type::text());
  Type event = OK(Type::enumeration("Event", {{"Signup", text}, {"Pending", std::nullopt}}));
  Type user = OK(Type::record({
      {"id", integer},
      {"tags", OK(Type::set(KeyKind::Text))},
      {"score", OK(Type::option(integer))},
      {"last", event},
  }));
  return OK(Type::map(KeyKind::Text, OK(Type::list(user))));
}

static void given_a_nested_type_when_rendered_then_the_text_is_klisp_syntax() {
  CHECK(OK(users_by_name().to_text()) ==
        "(map text (list {:id int :last Event :score (option int) :tags (set text)}))");
}

static void given_a_nested_type_when_inspected_then_every_part_reads_back() {
  Type by_name = users_by_name();
  CHECK(by_name.kind() == TypeKind::Map);
  CHECK(OK(by_name.key_kind()) == KeyKind::Text);
  Type users = OK(by_name.value_type());
  CHECK(users.kind() == TypeKind::List);
  Type user = OK(users.element());
  CHECK(user.kind() == TypeKind::Record);
  CHECK(OK(user.size()) == 4);
  CHECK(OK(user.field_name(1)) == "last");
  Type last = OK(user.field(1));
  CHECK(last.kind() == TypeKind::Enum);
  CHECK(OK(last.enum_name()) == "Event");
  CHECK(OK(last.tag(0)) == "Pending");
  CHECK(!OK(last.has_payload(0)));
  CHECK(OK(last.has_payload(1)));
  CHECK(OK(last.payload(1)).kind() == TypeKind::Text);
  Type score = OK(user.field(2));
  CHECK(OK(score.inner()).kind() == TypeKind::Int);
}

static void given_command_only_types_when_built_then_kinds_and_text_match() {
  CHECK(OK(Type::any()).kind() == TypeKind::Any);
  Type any_record = OK(Type::any_record());
  CHECK(any_record.kind() == TypeKind::OpenRecord);
  CHECK(OK(any_record.size()) == 0);
  CHECK(OK(any_record.to_text()) == "{...}");
  Type open = OK(Type::open_record({{"email", OK(Type::text())}}));
  CHECK(open.kind() == TypeKind::OpenRecord);
  Type pair = OK(Type::tuple({OK(Type::boolean()), OK(Type::floating())}));
  CHECK(pair.kind() == TypeKind::Tuple);
  CHECK(OK(pair.item(1)).kind() == TypeKind::Float);
  CHECK(OK(Type::unit()).kind() == TypeKind::Unit);
  Type blob = OK(Type::bytes());
  CHECK(blob.kind() == TypeKind::Bytes);
  CHECK(OK(blob.to_text()) == "bytes");
  Type by_blob = OK(Type::map(KeyKind::Bytes, OK(Type::integer())));
  CHECK(by_blob.kind() == TypeKind::Map);
  CHECK(OK(by_blob.key_kind()) == KeyKind::Bytes);
  CHECK(OK(by_blob.to_text()) == "(map bytes int)");
  Type blob_set = OK(Type::set(KeyKind::Bytes));
  CHECK(blob_set.kind() == TypeKind::Set);
  CHECK(OK(blob_set.key_kind()) == KeyKind::Bytes);
  Type empty_rec = OK(Type::record({}));
  CHECK(empty_rec.kind() == TypeKind::Record);
  CHECK(OK(empty_rec.size()) == 0);
  CHECK(OK(empty_rec.to_text()) == "{}");
}

static void given_invalid_parts_when_building_types_then_each_is_refused() {
  Type unit = OK(Type::unit());
  auto repeated = Type::record({{"a", unit}, {"a", unit}});
  CHECK(!repeated);
  CHECK(repeated.error().kind() == klisp::ErrorKind::InvalidArgument);
  CHECK(repeated.error().message() == "names[1] repeats the field name `a`");
  CHECK(!Type::record({{"", unit}}));
  CHECK(!Type::tuple({unit}));
  CHECK(!Type::option(OK(Type::any())));
  CHECK(!Type::enumeration("", {{"A", std::nullopt}}));
  CHECK(!Type::set(KeyKind::Invalid));
  CHECK(!unit.element());
}

static void given_script_opaque_and_unified_key_types_when_inspected_then_parts_round_trip() {
  Type text = OK(Type::text());
  Type integer = OK(Type::integer());
  Type email = OK(Type::script_opaque("Email", text));
  CHECK(email.kind() == TypeKind::ScriptOpaque);
  CHECK(OK(email.script_opaque_name()) == "Email");
  CHECK(OK(email.script_opaque_inner()).kind() == TypeKind::Text);
  CHECK(OK(email.to_text()) == "Email");

  Type prio = OK(Type::enumeration(
      "Priority", {{"Low", std::nullopt}, {"High", std::nullopt}}));
  Type by_email = OK(Type::map_with_key(email, prio));
  CHECK(by_email.kind() == TypeKind::Map);
  CHECK(OK(by_email.key_kind()) == KeyKind::ScriptOpaque);
  Type email_key = OK(by_email.key_type());
  CHECK(email_key.kind() == TypeKind::ScriptOpaque);
  CHECK(OK(email_key.script_opaque_name()) == "Email");

  Type prio_set = OK(Type::set_with_key(prio));
  CHECK(prio_set.kind() == TypeKind::Set);
  CHECK(OK(prio_set.key_kind()) == KeyKind::Enum);
  Type prio_key = OK(prio_set.key_type());
  CHECK(prio_key.kind() == TypeKind::Enum);
  CHECK(OK(prio_key.enum_name()) == "Priority");

  CHECK(!Type::script_opaque("Bad", OK(Type::any())));
  CHECK(!Type::map_with_key(OK(Type::floating()), integer));
  CHECK(!Type::set_with_key(OK(Type::list(integer))));
}

static void given_dyn_and_result_types_when_built_and_inspected_then_kinds_and_parts_match() {
  Type d = OK(Type::dyn());
  CHECK(d.kind() == TypeKind::Dyn);
  CHECK(OK(d.to_text()) == "dyn");

  Type res = OK(Type::result(d, OK(Type::text())));
  CHECK(res.kind() == TypeKind::Result);
  CHECK(OK(res.to_text()) == "(result dyn text)");
  CHECK(OK(res.result_ok()).kind() == TypeKind::Dyn);
  CHECK(OK(res.result_err()).kind() == TypeKind::Text);

  CHECK(!d.result_ok());
  CHECK(!d.result_err());
  CHECK(!Type::result(Type(), d));
  CHECK(!Type::result(d, Type()));
}

int main() {
  RUN(given_a_nested_type_when_rendered_then_the_text_is_klisp_syntax);
  RUN(given_a_nested_type_when_inspected_then_every_part_reads_back);
  RUN(given_command_only_types_when_built_then_kinds_and_text_match);
  RUN(given_invalid_parts_when_building_types_then_each_is_refused);
  RUN(given_script_opaque_and_unified_key_types_when_inspected_then_parts_round_trip);
  RUN(given_dyn_and_result_types_when_built_and_inspected_then_kinds_and_parts_match);
  return check::finish("types");
}
