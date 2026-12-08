#include <klisp.hpp>

#include <cstdio>

int main() {
  klisp::result<klisp::CompiledFn> double_it =
      klisp::declare("double_it", "(fn ^int [^int n] (* n 2))");
  if (!double_it) {
    std::fprintf(stderr, "declare failed: %.*s\n",
                 static_cast<int>(double_it.error().message().size()),
                 double_it.error().message().data());
    return 1;
  }
  klisp::result<klisp::Value> arg = klisp::Value::integer(21);
  if (!arg) {
    return 1;
  }
  klisp::CallOutcome outcome = double_it.value().call({std::move(arg).value()});
  if (!outcome.result) {
    return 1;
  }
  klisp::result<std::int64_t> doubled = outcome.result.value().as_int();
  if (!doubled) {
    return 1;
  }
  std::printf("double_it(21) = %lld\n", static_cast<long long>(doubled.value()));
  return 0;
}
