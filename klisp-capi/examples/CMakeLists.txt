set(klisp_example_warnings -Wall -Wextra -Werror -pedantic)
if(CMAKE_C_COMPILER_ID MATCHES "Clang")
  list(APPEND klisp_example_warnings -Wno-unused-command-line-argument)
endif()
set(klisp_host_app_expected "${PROJECT_SOURCE_DIR}/tests/host_app.expected")

set(klisp_example_environment "ASAN_OPTIONS=detect_leaks=1;UBSAN_OPTIONS=print_stacktrace=1:halt_on_error=1")

function(klisp_add_host_app target source)
  add_executable(${target} "${source}")
  klisp_use_stack_runner(${target} "${source}")
  target_link_libraries(${target} PRIVATE klisp::klisp)
  target_compile_options(${target} PRIVATE ${klisp_example_warnings} ${ARGN})
  foreach(test IN ITEMS ${target} ${target}.min_stack)
    add_test(NAME ${test}
      COMMAND "${CMAKE_COMMAND}" "-DPROGRAM=$<TARGET_FILE:${target}>"
              "-DEXPECTED=${klisp_host_app_expected}"
              -P "${PROJECT_SOURCE_DIR}/cmake/expect-output.cmake")
  endforeach()
  set_tests_properties(${target} PROPERTIES
    TIMEOUT 120
    ENVIRONMENT "${klisp_example_environment}")
  set_tests_properties(${target}.min_stack PROPERTIES
    TIMEOUT 120
    ENVIRONMENT "${klisp_example_environment};${klisp_min_stack_environment}")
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

if(KLISP_FEATURES MATCHES "(^|,)pipe(,|$)")
  set(klisp_pipe_app_expected "${PROJECT_SOURCE_DIR}/tests/pipe_app.expected")
  foreach(mode IN ITEMS exceptions noexcept)
    set(target pipe_app_cpp)
    set(extra)
    if(mode STREQUAL "noexcept")
      set(target pipe_app_cpp_noexcept)
      set(extra -fno-exceptions)
    endif()
    add_executable(${target} pipe_app.cpp)
    klisp_use_stack_runner(${target} pipe_app.cpp)
    target_link_libraries(${target} PRIVATE klisp::klisp)
    target_compile_options(${target} PRIVATE ${klisp_example_warnings} ${extra})
    set_target_properties(${target} PROPERTIES
      CXX_STANDARD 17
      CXX_STANDARD_REQUIRED ON
      CXX_EXTENSIONS OFF)
    add_test(NAME ${target}
      COMMAND "${CMAKE_COMMAND}" "-DPROGRAM=$<TARGET_FILE:${target}>"
              "-DEXPECTED=${klisp_pipe_app_expected}"
              -P "${PROJECT_SOURCE_DIR}/cmake/expect-output.cmake")
    set_tests_properties(${target} PROPERTIES
      TIMEOUT 120
      ENVIRONMENT "${klisp_example_environment}")
  endforeach()
endif()
