set(klisp_cpp_suites values types declare artifacts dialect limits handles io)
set(klisp_cpp_warnings -Wall -Wextra -Werror -pedantic)
if(CMAKE_CXX_COMPILER_ID MATCHES "Clang")
  list(APPEND klisp_cpp_warnings -Wno-unused-command-line-argument)
endif()

foreach(suite IN LISTS klisp_cpp_suites)
  foreach(mode IN ITEMS exceptions noexcept)
    set(target "klisp_hpp_${suite}_${mode}")
    add_executable(${target} "${suite}.cpp")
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
    set_tests_properties("klisp_hpp.${suite}.${mode}" PROPERTIES
      TIMEOUT 120
      ENVIRONMENT "ASAN_OPTIONS=detect_leaks=1;UBSAN_OPTIONS=print_stacktrace=1:halt_on_error=1")
  endforeach()
endforeach()
