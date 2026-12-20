#include "check.hpp"

#include <memory>
#include <stdexcept>
#include <string>
#include <utility>

using klisp::CompiledFn;
using klisp::Dialect;
using klisp::DialectBuilder;
using klisp::ErrorKind;
using klisp::Value;

static void given_builder_settings_when_built_then_the_dialect_reports_them() {
  DialectBuilder builder = OK(DialectBuilder::create());
  OK(builder.with_source_limits(4096, 32));
  OK(builder.with_type_limits(2048));
  OK(builder.with_expansion_limits(16, 500, 40));
  OK(builder.forbid_user_macros(true));
  Dialect dialect = OK(builder.build());
  klisp::SourceLimits source = OK(dialect.source_limits());
  CHECK(source.max_bytes == 4096 && source.max_nesting == 32);
  klisp::TypeLimits type_limits = OK(dialect.type_limits());
  CHECK(type_limits.max_nodes == 2048);
  klisp::ExpansionLimits expansion = OK(dialect.expansion_limits());
  CHECK(expansion.max_depth == 16 && expansion.max_nodes == 500 && expansion.max_nesting == 40);
  CHECK(OK(dialect.user_macros_forbidden()));
  OK(builder.with_source_limits(10, 32));
  CHECK(OK(dialect.source_limits()).max_bytes == 4096);
  CHECK(OK(OK(builder.build()).source_limits()).max_bytes == 10);

  OK(builder.with_source_limits(4096, 32));
  OK(builder.with_type_limits(8));
  Dialect tight = OK(builder.build());
  auto refused =
      klisp::declare_with(tight, "over", "(fn [x] (let [a [x x] b [a a] c {:x a :y b}] c))");
  CHECK(!refused);
  CHECK(refused.error().kind() == ErrorKind::Diagnostic);
  CHECK(refused.error().message().find("maximum type nodes (8)") != std::string_view::npos);
}

static void given_preludes_when_added_then_declarations_may_use_their_macros() {
  DialectBuilder builder = OK(DialectBuilder::create());
  OK(builder.prelude("(defsyntax twice ([?x] (+ ?x ?x)))"));
  OK(builder.with_core_prelude());
  Dialect dialect = OK(builder.build());
  CompiledFn doubled = OK(klisp::declare_with(dialect, "d", "(fn ^int [^int x] (-> x twice))"));
  CHECK(OK(OK(doubled.call({OK(Value::integer(4))}).result).as_int()) == 8);
  CHECK(!klisp::declare("d", "(fn ^int [^int x] (twice x))"));
  CHECK(!builder.prelude(std::string_view("\xff", 1)));
}

static void given_reserved_names_when_user_source_binds_one_then_it_is_refused() {
  DialectBuilder builder = OK(DialectBuilder::create());
  OK(builder.reserve_names({"host_secret"}));
  Dialect dialect = OK(builder.build());
  auto bound = klisp::declare_with(dialect, "f", "(fn [host_secret] host_secret)");
  CHECK(!bound);
  CHECK(bound.error().kind() == ErrorKind::Diagnostic);
  CHECK(!builder.reserve_names({""}));
}

#if defined(KLISP_FEATURE_INCLUDE)
static const char *const includer = "(include \"lib.klisp\") (fn ^Num [^Num x] (+ x 1))";

static klisp::Loader library_loader(std::shared_ptr<int> calls) {
  return [calls](std::string_view name) -> klisp::result<std::string, std::string> {
    ++*calls;
    if (name == "lib.klisp") {
      return std::string("(deftype Num int)");
    }
    return klisp::unexpected<std::string>("unknown include `" + std::string(name) + "`");
  };
}

static void given_a_function_loader_when_source_includes_a_file_then_the_loader_answers() {
  auto calls = std::make_shared<int>(0);
  DialectBuilder builder = OK(DialectBuilder::create());
  OK(builder.with_loader(library_loader(calls)));
  Dialect dialect = OK(builder.build());
  CompiledFn bumped = OK(klisp::declare_with(dialect, "f", includer));
  CHECK(OK(OK(bumped.call({OK(Value::integer(41))}).result).as_int()) == 42);
  CHECK(*calls == 1);
}

static void given_a_loader_that_refuses_when_source_includes_then_the_diagnostic_carries_its_message() {
  DialectBuilder builder = OK(DialectBuilder::create());
  OK(builder.with_loader(library_loader(std::make_shared<int>(0))));
  Dialect dialect = OK(builder.build());
  auto refused = klisp::declare_with(dialect, "f", "(include \"nope.klisp\") (fn [] 1)");
  CHECK(!refused);
  CHECK(refused.error().kind() == ErrorKind::Diagnostic);
  CHECK(refused.error().message().find("unknown include `nope.klisp`") != std::string_view::npos);
}

static void given_a_loader_when_builder_and_dialects_are_dropped_then_its_state_is_released_once() {
  auto calls = std::make_shared<int>(0);
  {
    DialectBuilder builder = OK(DialectBuilder::create());
    OK(builder.with_loader(library_loader(calls)));
    Dialect first = OK(builder.build());
    Dialect copy = first;
    CHECK(calls.use_count() == 2);
    OK(builder.with_loader(library_loader(calls)));
    CHECK(calls.use_count() == 3);
    DialectBuilder moved = std::move(builder);
    CHECK(OK(OK(klisp::declare_with(copy, "f", includer)).call({OK(Value::integer(1))}).result)
              .as_int()
              .value() == 2);
  }
  CHECK(calls.use_count() == 1);
}

#if defined(__cpp_exceptions)
static void given_a_loader_that_throws_when_source_includes_then_the_include_is_refused() {
  DialectBuilder builder = OK(DialectBuilder::create());
  OK(builder.with_loader([](std::string_view) -> klisp::result<std::string, std::string> {
    throw std::runtime_error("disk on fire");
  }));
  OK(builder.build());
  Dialect dialect = OK(builder.build());
  auto refused = klisp::declare_with(dialect, "f", includer);
  CHECK(!refused);
  CHECK(refused.error().kind() == ErrorKind::Diagnostic);
  CHECK(refused.error().message().find("disk on fire") != std::string_view::npos);
  DialectBuilder odd = OK(DialectBuilder::create());
  OK(odd.with_loader([](std::string_view) -> klisp::result<std::string, std::string> { throw 7; }));
  auto odd_refusal = klisp::declare_with(OK(odd.build()), "f", includer);
  CHECK(!odd_refusal);
  CHECK(odd_refusal.error().message().find("exception") != std::string_view::npos);
}
#endif
#endif

#if defined(KLISP_FEATURE_FS_LOADER)
static void given_an_fs_loader_when_source_includes_a_parent_path_then_it_is_refused() {
  DialectBuilder builder = OK(DialectBuilder::create());
  OK(builder.with_fs_loader("."));
  Dialect dialect = OK(builder.build());
  auto escaped = klisp::declare_with(dialect, "f", "(include \"../x.klisp\") (fn [] 1)");
  CHECK(!escaped);
  CHECK(escaped.error().kind() == ErrorKind::Diagnostic);
  CHECK(!builder.with_fs_loader(""));
}
#endif

static void given_commands_with_io_capabilities_when_declared_then_signature_reports_them() {
  DialectBuilder builder = OK(DialectBuilder::create());
  klisp::Type int_t = OK(klisp::Type::integer());
  klisp::Type text_t = OK(klisp::Type::text());
  klisp::Type unit_t = OK(klisp::Type::unit());

  OK(builder.command("db/query", {int_t}, text_t, {"db/read"}));
  OK(builder.command("db/exec", {text_t}, unit_t, {"db/write", "audit"}));
  OK(builder.command("legacy/ping", {}, unit_t));

  auto empty_cap = builder.command("bad/empty", {}, unit_t, {""});
  CHECK(!empty_cap && empty_cap.error().kind() == ErrorKind::InvalidArgument);
  auto reserved_cap = builder.command("bad/io", {}, unit_t, {"io"});
  CHECK(!reserved_cap && reserved_cap.error().kind() == ErrorKind::InvalidArgument);
  auto bad_utf8 = builder.command("bad/utf8", {}, unit_t, {std::string_view("\xff", 1)});
  CHECK(!bad_utf8 && bad_utf8.error().kind() == ErrorKind::InvalidArgument);

  Dialect dialect = OK(builder.build());

  klisp::Signature pure_sig =
      OK(OK(klisp::declare_with(dialect, "pure_fn", "(fn [^int x] (+ x 1))")).signature());
  CHECK(!OK(pure_sig.io()));
  CHECK(!OK(pure_sig.io_untagged()));
  CHECK(OK(pure_sig.io_capability_count()) == 0);
  auto pure_oob = pure_sig.io_capability(0);
  CHECK(!pure_oob && pure_oob.error().kind() == ErrorKind::InvalidArgument);

  klisp::Signature read_sig =
      OK(OK(klisp::declare_with(dialect, "read_fn", "(fn [^int id] (db/query id))")).signature());
  CHECK(OK(read_sig.io()));
  CHECK(!OK(read_sig.io_untagged()));
  CHECK(OK(read_sig.io_capability_count()) == 1);
  CHECK(OK(read_sig.io_capability(0)) == "db/read");
  auto read_oob = read_sig.io_capability(1);
  CHECK(!read_oob && read_oob.error().kind() == ErrorKind::InvalidArgument);

  klisp::Signature rw_sig =
      OK(OK(klisp::declare_with(dialect, "rw_fn",
                                "(fn [^int id] (let [t (db/query id)] (db/exec t)))"))
             .signature());
  CHECK(OK(rw_sig.io()));
  CHECK(!OK(rw_sig.io_untagged()));
  CHECK(OK(rw_sig.io_capability_count()) == 3);
  CHECK(OK(rw_sig.io_capability(0)) == "audit");
  CHECK(OK(rw_sig.io_capability(1)) == "db/read");
  CHECK(OK(rw_sig.io_capability(2)) == "db/write");

  klisp::Signature mixed_sig =
      OK(OK(klisp::declare_with(dialect, "mixed_fn",
                                "(fn [^int id] (let [_ (legacy/ping)] (db/query id)))"))
             .signature());
  CHECK(OK(mixed_sig.io()));
  CHECK(OK(mixed_sig.io_untagged()));
  CHECK(OK(mixed_sig.io_capability_count()) == 1);
  CHECK(OK(mixed_sig.io_capability(0)) == "db/read");
}

int main() {
  RUN(given_builder_settings_when_built_then_the_dialect_reports_them);
  RUN(given_preludes_when_added_then_declarations_may_use_their_macros);
  RUN(given_reserved_names_when_user_source_binds_one_then_it_is_refused);
  RUN(given_commands_with_io_capabilities_when_declared_then_signature_reports_them);
#if defined(KLISP_FEATURE_INCLUDE)
  RUN(given_a_function_loader_when_source_includes_a_file_then_the_loader_answers);
  RUN(given_a_loader_that_refuses_when_source_includes_then_the_diagnostic_carries_its_message);
  RUN(given_a_loader_when_builder_and_dialects_are_dropped_then_its_state_is_released_once);
#if defined(__cpp_exceptions)
  RUN(given_a_loader_that_throws_when_source_includes_then_the_include_is_refused);
#endif
#endif
#if defined(KLISP_FEATURE_FS_LOADER)
  RUN(given_an_fs_loader_when_source_includes_a_parent_path_then_it_is_refused);
#endif
  return check::finish("dialect");
}
