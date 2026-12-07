#ifndef KLISP_TESTS_CHECK_HPP
#define KLISP_TESTS_CHECK_HPP

#include "klisp.hpp"

#include <cstdio>
#include <cstdlib>
#include <string_view>
#include <utility>

namespace check {

inline int failures = 0;

inline void report(const char *file, int line, const char *what) {
  std::fprintf(stderr, "%s:%d: CHECK failed: %s\n", file, line, what);
  ++failures;
}

[[noreturn]] inline void stop(const char *file, int line, const char *expr,
                              const klisp::Error &error) {
  std::string_view message = error.message();
  std::fprintf(stderr, "%s:%d: %s failed (kind %d): %.*s\n", file, line, expr,
               static_cast<int>(error.kind()), static_cast<int>(message.size()), message.data());
  std::abort();
}

template <class T>
T ok(klisp::result<T> &&outcome, const char *file, int line, const char *expr) {
  if (!outcome) {
    stop(file, line, expr, outcome.error());
  }
  return std::move(outcome).value();
}

inline void ok(klisp::result<void> &&outcome, const char *file, int line, const char *expr) {
  if (!outcome) {
    stop(file, line, expr, outcome.error());
  }
}

inline int finish(const char *suite) {
  if (failures != 0) {
    std::fprintf(stderr, "%s: %d check(s) failed\n", suite, failures);
    return 1;
  }
  std::printf("%s: all checks passed\n", suite);
  return 0;
}

}

#define CHECK(cond)                                  \
  do {                                               \
    if (!(cond)) {                                   \
      check::report(__FILE__, __LINE__, #cond);      \
    }                                                \
  } while (0)

#define OK(expr) check::ok((expr), __FILE__, __LINE__, #expr)

#define RUN(test)                     \
  do {                                \
    std::printf("test %s\n", #test);  \
    test();                           \
  } while (0)

#endif
