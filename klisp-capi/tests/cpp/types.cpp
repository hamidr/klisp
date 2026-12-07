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
}

static void given_invalid_parts_when_building_types_then_each_is_refused() {
  Type unit = OK(Type::unit());
  auto repeated = Type::record({{"a", unit}, {"a", unit}});
  CHECK(!repeated);
  CHECK(repeated.error().kind() == klisp::ErrorKind::InvalidArgument);
  CHECK(repeated.error().message() == "names[1] repeats the field name `a`");
  CHECK(!Type::record({}));
  CHECK(!Type::tuple({unit}));
  CHECK(!Type::option(OK(Type::any())));
  CHECK(!Type::enumeration("", {{"A", std::nullopt}}));
  CHECK(!Type::set(KeyKind::Invalid));
  CHECK(!unit.element());
}

int main() {
  RUN(given_a_nested_type_when_rendered_then_the_text_is_klisp_syntax);
  RUN(given_a_nested_type_when_inspected_then_every_part_reads_back);
  RUN(given_command_only_types_when_built_then_kinds_and_text_match);
  RUN(given_invalid_parts_when_building_types_then_each_is_refused);
  return check::finish("types");
}
