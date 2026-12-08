#include <klisp.h>

#include <stdint.h>
#include <stdio.h>
#include <string.h>

int main(void) {
  static const char name[] = "double_it";
  static const char source[] = "(fn ^int [^int n] (* n 2))";
  klisp_compiled_fn *double_it = NULL;
  klisp_value *arg = NULL;
  klisp_value *result = NULL;
  const klisp_value *args[1] = {NULL};
  int64_t doubled = 0;
  int exit_code = 1;
  if (klisp_declare(name, strlen(name), source, strlen(source), &double_it, NULL) ==
          KLISP_STATUS_OK &&
      klisp_value_new_int(21, &arg, NULL) == KLISP_STATUS_OK) {
    args[0] = arg;
    if (klisp_compiled_fn_call(double_it, args, 1, NULL, &result, NULL, NULL) == KLISP_STATUS_OK &&
        klisp_value_get_int(result, &doubled, NULL) == KLISP_STATUS_OK) {
      printf("double_it(21) = %lld\n", (long long)doubled);
      exit_code = 0;
    }
  }
  klisp_value_free(result);
  klisp_value_free(arg);
  klisp_compiled_fn_free(double_it);
  return exit_code;
}
