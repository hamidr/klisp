/* Test-only main that runs a program's renamed main on a thread of a chosen
 * stack size, so ctest can check KLISP_MIN_STACK_BYTES (ADR-031 G8).
 *
 * Compile the program's own source with -Dmain=klisp_sized_main (and
 * KLISP_STACK_RUNNER_C_MAIN=1 on this file when that source is C), then link
 * this file. KLISP_TEST_STACK_BYTES picks the stack:
 *   unset or empty  run klisp_sized_main on the main thread, as before;
 *   min             a thread of exactly KLISP_MIN_STACK_BYTES, or exit 2 when
 *                   that is not a page multiple of at least the minimum;
 *   <bytes>         a thread of that many bytes (decimal digits, above 0),
 *                   rounded up to the page size and to the platform's
 *                   minimum thread stack;
 *   anything else   exit 2, as does a count that overflows once rounded. */
#include "klisp.h"

#include <cerrno>
#include <climits>
#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string_view>

#include <pthread.h>
#include <unistd.h>

#if defined(KLISP_STACK_RUNNER_C_MAIN) && KLISP_STACK_RUNNER_C_MAIN
extern "C" int klisp_sized_main(void);
#else
int klisp_sized_main();
#endif

namespace {

constexpr std::string_view min_mode = "min";

struct Run {
  int status = 0;
};

void *run_main(void *raw) {
  static_cast<Run *>(raw)->status = klisp_sized_main();
  return nullptr;
}

bool round_up(std::size_t &bytes, std::size_t unit) {
  if (unit == 0) {
    return true;
  }
  std::size_t remainder = bytes % unit;
  if (remainder == 0) {
    return true;
  }
  if (bytes > SIZE_MAX - (unit - remainder)) {
    return false;
  }
  bytes += unit - remainder;
  return true;
}

std::size_t platform_min_stack() {
  long reported = sysconf(_SC_THREAD_STACK_MIN);
  return reported > 0 ? static_cast<std::size_t>(reported) : static_cast<std::size_t>(PTHREAD_STACK_MIN);
}

bool parse_count(const char *text, std::size_t &bytes) {
  if (*text < '0' || *text > '9') {
    return false;
  }
  char *end = nullptr;
  errno = 0;
  unsigned long long parsed = std::strtoull(text, &end, 10);
  if (errno != 0 || *end != '\0' || parsed == 0 || parsed > SIZE_MAX) {
    return false;
  }
  bytes = static_cast<std::size_t>(parsed);
  return true;
}

bool parse_size(const char *text, std::size_t &bytes) {
  if (text == min_mode) {
    bytes = KLISP_MIN_STACK_BYTES;
  } else if (!parse_count(text, bytes)) {
    return false;
  }
  long page = sysconf(_SC_PAGESIZE);
  return round_up(bytes, page > 0 ? static_cast<std::size_t>(page) : 0);
}

int fail(const char *what, int code) {
  std::fprintf(stderr, "stack_runner: %s: %s\n", what, std::strerror(code));
  return 2;
}

}

int main() {
  const char *requested = std::getenv("KLISP_TEST_STACK_BYTES");
  if (requested == nullptr || *requested == '\0') {
    return klisp_sized_main();
  }
  std::size_t bytes = 0;
  if (!parse_size(requested, bytes)) {
    std::fprintf(stderr,
                 "stack_runner: KLISP_TEST_STACK_BYTES=%s is not \"min\" or a positive byte count "
                 "that fits a page-rounded size_t\n",
                 requested);
    return 2;
  }
  if (bytes < platform_min_stack()) {
    bytes = platform_min_stack();
  }
  if (requested == min_mode && bytes != KLISP_MIN_STACK_BYTES) {
    std::fprintf(stderr, "stack_runner: KLISP_MIN_STACK_BYTES is not a usable stack size here (%zu bytes)\n",
                 bytes);
    return 2;
  }
  pthread_attr_t attr;
  int code = pthread_attr_init(&attr);
  if (code != 0) {
    return fail("pthread_attr_init", code);
  }
  code = pthread_attr_setstacksize(&attr, bytes);
  if (code != 0) {
    pthread_attr_destroy(&attr);
    return fail("pthread_attr_setstacksize", code);
  }
  Run run;
  pthread_t thread;
  code = pthread_create(&thread, &attr, run_main, &run);
  pthread_attr_destroy(&attr);
  if (code != 0) {
    return fail("pthread_create", code);
  }
  code = pthread_join(thread, nullptr);
  if (code != 0) {
    return fail("pthread_join", code);
  }
  return run.status;
}
