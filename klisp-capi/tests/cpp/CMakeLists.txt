set(klisp_cpp_suites values types declare artifacts dialect limits handles io deep)
set(klisp_cpp_warnings -Wall -Wextra -Werror -pedantic)
if(CMAKE_CXX_COMPILER_ID MATCHES "Clang")
  list(APPEND klisp_cpp_warnings -Wno-unused-command-line-argument)
endif()
set(klisp_cpp_environment "ASAN_OPTIONS=detect_leaks=1;UBSAN_OPTIONS=print_stacktrace=1:halt_on_error=1")

foreach(suite IN LISTS klisp_cpp_suites)
  foreach(mode IN ITEMS exceptions noexcept)
    set(target "klisp_hpp_${suite}_${mode}")
    add_executable(${target} "${suite}.cpp")
    klisp_use_stack_runner(${target} "${suite}.cpp")
    target_link_libraries(${target} PRIVATE klisp::klisp)
    set_target_properties(${target} PROPERTIES
      CXX_STANDARD 17
      CXX_STANDARD_REQUIRED ON
      CXX_EXTENSIONS OFF)
    target_compile_options(${target} PRIVATE ${klisp_cpp_warnings})
    if(mode STREQUAL "noexcept")
      target_compile_options(${target} PRIVATE -fno-exceptions)
    endif()
    add_test(NAME "klisp_hpp.${suite}.${mode}" COMMAND ${target})
    add_test(NAME "klisp_hpp.${suite}.${mode}.min_stack" COMMAND ${target})
    set_tests_properties("klisp_hpp.${suite}.${mode}" PROPERTIES
      TIMEOUT 120
      ENVIRONMENT "${klisp_cpp_environment}")
    set_tests_properties("klisp_hpp.${suite}.${mode}.min_stack" PROPERTIES
      TIMEOUT 120
      ENVIRONMENT "${klisp_cpp_environment};${klisp_min_stack_environment}")
  endforeach()
endforeach()

set(klisp_stack_runner_rejects
    "abc|letters" "0|zero" "-5|negative" "18446744073709551615|rounding_overflow"
    "18446744073709551616|out_of_range")
foreach(entry IN LISTS klisp_stack_runner_rejects)
  string(REPLACE "|" ";" entry "${entry}")
  list(GET entry 0 bytes)
  list(GET entry 1 name)
  add_test(NAME "klisp_stack_runner.rejects.${name}" COMMAND klisp_hpp_handles_exceptions)
  set_tests_properties("klisp_stack_runner.rejects.${name}" PROPERTIES
    TIMEOUT 120
    ENVIRONMENT "KLISP_TEST_STACK_BYTES=${bytes}"
    PASS_REGULAR_EXPRESSION "stack_runner: KLISP_TEST_STACK_BYTES=.* is not \"min\"")
endforeach()
