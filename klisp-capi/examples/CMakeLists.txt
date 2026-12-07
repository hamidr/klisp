set(klisp_example_warnings -Wall -Wextra -Werror -pedantic)
if(CMAKE_C_COMPILER_ID MATCHES "Clang")
  list(APPEND klisp_example_warnings -Wno-unused-command-line-argument)
endif()
set(klisp_host_app_expected "${PROJECT_SOURCE_DIR}/tests/host_app.expected")

function(klisp_add_host_app target source)
  add_executable(${target} "${source}")
  target_link_libraries(${target} PRIVATE klisp::klisp)
  target_compile_options(${target} PRIVATE ${klisp_example_warnings} ${ARGN})
  add_test(NAME ${target}
    COMMAND "${CMAKE_COMMAND}" "-DPROGRAM=$<TARGET_FILE:${target}>"
            "-DEXPECTED=${klisp_host_app_expected}"
            -P "${PROJECT_SOURCE_DIR}/cmake/expect-output.cmake")
  set_tests_properties(${target} PROPERTIES
    TIMEOUT 120
    ENVIRONMENT "ASAN_OPTIONS=detect_leaks=1;UBSAN_OPTIONS=print_stacktrace=1:halt_on_error=1")
endfunction()

klisp_add_host_app(host_app_c host_app.c)
set_target_properties(host_app_c PROPERTIES
  C_STANDARD 99
  C_STANDARD_REQUIRED ON
  C_EXTENSIONS OFF)

foreach(mode IN ITEMS exceptions noexcept)
  set(target host_app_cpp)
  set(extra)
  if(mode STREQUAL "noexcept")
    set(target host_app_cpp_noexcept)
    set(extra -fno-exceptions)
  endif()
  klisp_add_host_app(${target} host_app.cpp ${extra})
  set_target_properties(${target} PROPERTIES
    CXX_STANDARD 17
    CXX_STANDARD_REQUIRED ON
    CXX_EXTENSIONS OFF)
endforeach()
