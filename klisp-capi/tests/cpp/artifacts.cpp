#include "check.hpp"

#include <string>

using klisp::CompiledFn;
using klisp::Value;

static void given_a_function_when_saved_as_an_artifact_and_restored_then_it_still_runs() {
  CompiledFn add = OK(klisp::declare("add", "(fn ^int [^int a ^int b] (+ a b))"));
  std::string artifact = OK(add.to_artifact_text());
  CHECK(!artifact.empty());
  CompiledFn restored = OK(CompiledFn::from_artifact_text(artifact));
  CHECK(OK(restored.name()) == "add");
  Value sum = OK(restored.call({OK(Value::integer(2)), OK(Value::integer(40))}).result);
  CHECK(OK(sum.as_int()) == 42);
  CHECK(OK(OK(restored.signature()).to_text()) == OK(OK(add.signature()).to_text()));
}

static void given_an_artifact_when_its_expanded_text_is_read_then_it_declares_again() {
  CompiledFn add = OK(klisp::declare("add", "(fn ^int [^int a ^int b] (+ a b))"));
  std::string artifact = OK(add.to_artifact_text());
  std::string source = OK(klisp::artifact_expanded_text(artifact));
  CHECK(source == OK(add.expanded()));
  CompiledFn again = OK(klisp::declare("add", source));
  CHECK(OK(OK(again.call({OK(Value::integer(1)), OK(Value::integer(1))}).result).as_int()) == 2);
  CHECK(OK(klisp::artifact_expanded_text_with(artifact, artifact.size(), 100)) == source);
}

static void given_damaged_or_oversized_artifact_text_when_restored_then_it_is_refused() {
  CompiledFn add = OK(klisp::declare("add", "(fn ^int [^int a ^int b] (+ a b))"));
  std::string artifact = OK(add.to_artifact_text());
  auto truncated = CompiledFn::from_artifact_text(std::string_view(artifact).substr(0, artifact.size() / 2));
  CHECK(!truncated);
  CHECK(truncated.error().kind() == klisp::ErrorKind::Artifact);
  auto oversized = CompiledFn::from_artifact_text_with(artifact, 8, 100);
  CHECK(!oversized);
  CHECK(oversized.error().kind() == klisp::ErrorKind::Artifact);
  CHECK(!klisp::artifact_expanded_text("not an artifact"));
  CHECK(!klisp::artifact_expanded_text_with(artifact, 8, 100));
}

int main() {
  RUN(given_a_function_when_saved_as_an_artifact_and_restored_then_it_still_runs);
  RUN(given_an_artifact_when_its_expanded_text_is_read_then_it_declares_again);
  RUN(given_damaged_or_oversized_artifact_text_when_restored_then_it_is_refused);
  return check::finish("artifacts");
}
