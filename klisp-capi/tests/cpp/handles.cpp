#include "check.hpp"

#include <memory>
#include <string>
#include <type_traits>
#include <utility>
#include <vector>

using klisp::ErrorKind;
using klisp::Value;

static_assert(std::is_copy_constructible_v<klisp::Value>);
static_assert(std::is_copy_constructible_v<klisp::Type>);
static_assert(std::is_copy_constructible_v<klisp::CompiledFn>);
static_assert(std::is_copy_constructible_v<klisp::Dialect>);
static_assert(!std::is_copy_constructible_v<klisp::DialectBuilder>);
static_assert(!std::is_copy_constructible_v<klisp::Limits>);
static_assert(!std::is_copy_constructible_v<klisp::Signature>);
static_assert(!std::is_copy_constructible_v<klisp::Error>);
static_assert(std::is_nothrow_move_constructible_v<klisp::Value>);
static_assert(std::is_nothrow_move_assignable_v<klisp::Value>);
static_assert(std::is_nothrow_move_constructible_v<klisp::Error>);
static_assert(std::is_nothrow_move_constructible_v<klisp::Limits>);
#if defined(KLISP_FEATURE_MODULES)
static_assert(std::is_copy_constructible_v<klisp::Module>);
#endif

template <class T, class = void>
struct has_release : std::false_type {};

template <class T>
struct has_release<T, std::void_t<decltype(std::declval<T &>().release())>> : std::true_type {};

static_assert(has_release<klisp::Value>::value);
static_assert(has_release<klisp::Type>::value);
static_assert(has_release<klisp::Signature>::value);
static_assert(has_release<klisp::CompiledFn>::value);
static_assert(has_release<klisp::Dialect>::value);
static_assert(has_release<klisp::DialectBuilder>::value);
#if defined(KLISP_FEATURE_MODULES)
static_assert(has_release<klisp::Module>::value);
#endif
static_assert(!has_release<klisp::Limits>::value,
              "Limits::release would detach the C handle from the callbacks it points into");
static_assert(!has_release<klisp::detail::handle_owner<
                  klisp::Limits, klisp::detail::unique_handle<klisp_limits, klisp_limits_free>>>::value,
              "naming the base must not reach Limits' C handle either");
static_assert(std::is_convertible_v<int, klisp::result<long>>);
static_assert(std::is_convertible_v<const char *, klisp::result<std::string>>);
static_assert(!std::is_convertible_v<int, klisp::result<std::vector<int>>>,
              "an explicit T constructor stays explicit through result<T>");
static_assert(std::is_constructible_v<klisp::result<std::vector<int>>, std::size_t>);
static_assert(!std::is_convertible_v<int, klisp::CallOutcome>);

static void given_a_value_when_moved_then_the_source_is_empty_and_reads_fail_safely() {
  Value original = OK(Value::integer(5));
  Value moved = std::move(original);
  CHECK(moved.valid());
  CHECK(!original.valid());
  CHECK(original.kind() == klisp::ValueKind::Invalid);
  auto read = original.as_int();
  CHECK(!read);
  CHECK(read.error().kind() == ErrorKind::InvalidArgument);
  CHECK(!original.to_edn());
  CHECK(OK(moved.as_int()) == 5);
}

static void given_a_value_when_copied_then_both_handles_share_it_and_free_independently() {
  Value text = OK(Value::text("shared"));
  std::string_view view;
  {
    Value copy = text;
    CHECK(copy.valid() && text.valid());
    view = OK(copy.as_text());
    CHECK(view == "shared");
  }
  CHECK(OK(text.as_text()) == "shared");
  Value assigned;
  assigned = text;
  text = Value();
  CHECK(OK(assigned.as_text()) == "shared");
}

static void given_handles_when_assigned_over_and_self_assigned_then_nothing_leaks_or_double_frees() {
  Value a = OK(Value::integer(1));
  Value b = OK(Value::integer(2));
  a = b;
  a = std::move(b);
  Value &alias = a;
  a = alias;
  a = std::move(alias);
  CHECK(OK(a.as_int()) == 2);
  std::vector<Value> many(8, a);
  many.erase(many.begin() + 2);
  many.push_back(std::move(a));
  CHECK(many.size() == 8);
  klisp::Type t = OK(klisp::Type::integer());
  klisp::Type u = t;
  t = std::move(u);
  CHECK(t.kind() == klisp::TypeKind::Int);
}

static void given_a_raw_handle_when_released_and_adopted_then_ownership_moves_once() {
  Value number = OK(Value::integer(9));
  klisp_value *raw = number.release();
  CHECK(!number.valid());
  CHECK(klisp_value_get_kind(raw) == KLISP_VALUE_KIND_INT);
  Value adopted = Value::adopt(raw);
  CHECK(adopted.raw() == raw);
  CHECK(OK(adopted.as_int()) == 9);
}

static void given_move_only_handles_when_moved_then_the_source_is_refused_without_crashing() {
  klisp::DialectBuilder builder = OK(klisp::DialectBuilder::create());
  klisp::DialectBuilder moved = std::move(builder);
  CHECK(!builder.build());
  CHECK(builder.build().error().kind() == ErrorKind::InvalidArgument);
  CHECK(moved.build().has_value());
  klisp::CompiledFn fn = OK(klisp::declare("id", "(fn ^int [^int x] x)"));
  klisp::Signature signature = OK(fn.signature());
  klisp::Signature taken = std::move(signature);
  CHECK(!signature.to_text());
  CHECK(OK(taken.to_text()) == "(int) -> int");
  klisp::CompiledFn empty;
  CHECK(!empty.call({}).result);
  CHECK(!klisp::declare_with(klisp::Dialect(), "f", "(fn [] 1)"));
}

static void given_an_error_when_moved_then_its_fields_move_with_it() {
  auto failed = klisp::declare("broken", "(fn [x");
  CHECK(!failed);
  klisp::Error error = std::move(failed).error();
  CHECK(error.kind() == ErrorKind::Diagnostic);
  klisp::Error moved = std::move(error);
  CHECK(moved.kind() == ErrorKind::Diagnostic);
  CHECK(!moved.message().empty());
  CHECK(error.raw() == nullptr);
  CHECK(error.message().empty());
  CHECK(!error.position().has_value());
}

static void given_results_when_inspected_then_they_behave_like_expected() {
  klisp::result<int> good = 4;
  CHECK(good.has_value() && *good == 4 && good.value() == 4);
  CHECK(good.value_or(9) == 4);
  klisp::result<int, std::string> bad = klisp::unexpected<std::string>("nope");
  CHECK(!bad);
  CHECK(bad.error() == "nope");
  CHECK(bad.value_or(9) == 9);
  klisp::result<std::string, std::string> same = std::string("value");
  CHECK(same && same->size() == 5);
  klisp::result<std::unique_ptr<int>> owned = std::make_unique<int>(3);
  std::unique_ptr<int> taken = std::move(owned).value();
  CHECK(taken && *taken == 3);
  klisp::result<void> done;
  CHECK(done.has_value());
  klisp::result<void, int> refused = klisp::unexpected<int>(7);
  CHECK(!refused && refused.error() == 7);
}

int main() {
  RUN(given_a_value_when_moved_then_the_source_is_empty_and_reads_fail_safely);
  RUN(given_a_value_when_copied_then_both_handles_share_it_and_free_independently);
  RUN(given_handles_when_assigned_over_and_self_assigned_then_nothing_leaks_or_double_frees);
  RUN(given_a_raw_handle_when_released_and_adopted_then_ownership_moves_once);
  RUN(given_move_only_handles_when_moved_then_the_source_is_refused_without_crashing);
  RUN(given_an_error_when_moved_then_its_fields_move_with_it);
  RUN(given_results_when_inspected_then_they_behave_like_expected);
  return check::finish("handles");
}
