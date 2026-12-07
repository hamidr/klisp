cmake_minimum_required(VERSION 3.21)

project(klisp_capi VERSION 0.9.0 LANGUAGES C CXX)

option(KLISP_SANITIZE "Build C and C++ targets with AddressSanitizer and UndefinedBehaviorSanitizer" OFF)
option(KLISP_BUILD_TESTS "Build the klisp.hpp ctest suite" ${PROJECT_IS_TOP_LEVEL})

find_program(KLISP_CARGO cargo REQUIRED)

set(KLISP_CARGO_TARGET_DIR "${CMAKE_CURRENT_BINARY_DIR}/cargo")
set(klisp_release_configs Release,RelWithDebInfo,MinSizeRel)
set(KLISP_CARGO_PROFILE "$<IF:$<CONFIG:${klisp_release_configs}>,release,dev>")
set(KLISP_CARGO_PROFILE_DIR "$<IF:$<CONFIG:${klisp_release_configs}>,release,debug>")
set(KLISP_STATIC_LIBRARY
    "${KLISP_CARGO_TARGET_DIR}/${KLISP_CARGO_PROFILE_DIR}/${CMAKE_STATIC_LIBRARY_PREFIX}klisp_capi${CMAKE_STATIC_LIBRARY_SUFFIX}")

if(APPLE)
  set(klisp_default_native_libs "")
elseif(UNIX)
  set(klisp_default_native_libs gcc_s util rt pthread m dl c)
else()
  message(FATAL_ERROR "klisp-capi supports Linux and macOS (ADR-031 Decision 11)")
endif()
set(KLISP_NATIVE_LIBS "${klisp_default_native_libs}" CACHE STRING
    "System libraries the Rust staticlib needs, as rustc lists them with --print native-static-libs")

add_custom_target(klisp_cargo ALL
  COMMAND "${CMAKE_COMMAND}" -E env "CARGO_TARGET_DIR=${KLISP_CARGO_TARGET_DIR}"
          "${KLISP_CARGO}" build --manifest-path "${CMAKE_CURRENT_SOURCE_DIR}/Cargo.toml"
          --lib --profile "${KLISP_CARGO_PROFILE}"
  BYPRODUCTS "${KLISP_STATIC_LIBRARY}"
  WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
  USES_TERMINAL
  VERBATIM
  COMMENT "Building klisp-capi with cargo")

add_library(klisp INTERFACE)
add_library(klisp::klisp ALIAS klisp)
target_include_directories(klisp INTERFACE "${CMAKE_CURRENT_SOURCE_DIR}/include")
target_link_libraries(klisp INTERFACE "${KLISP_STATIC_LIBRARY}" ${KLISP_NATIVE_LIBS})
add_dependencies(klisp klisp_cargo)

if(KLISP_SANITIZE)
  set(klisp_sanitize_flags -g -fsanitize=address,undefined -fno-sanitize-recover=undefined
      -fno-omit-frame-pointer)
  add_compile_options(${klisp_sanitize_flags})
  add_link_options(${klisp_sanitize_flags})
endif()

if(KLISP_BUILD_TESTS)
  find_package(Threads REQUIRED)
  set(klisp_min_stack_environment "KLISP_TEST_STACK_BYTES=min")

  function(klisp_use_stack_runner target source)
    set_source_files_properties("${source}" PROPERTIES COMPILE_DEFINITIONS main=klisp_sized_main)
    target_sources(${target} PRIVATE "${PROJECT_SOURCE_DIR}/tests/cpp/stack_runner.cpp")
    target_link_libraries(${target} PRIVATE Threads::Threads)
    set_target_properties(${target} PROPERTIES
      CXX_STANDARD 17
      CXX_STANDARD_REQUIRED ON
      CXX_EXTENSIONS OFF)
    if(source MATCHES "\\.c$")
      target_compile_definitions(${target} PRIVATE KLISP_STACK_RUNNER_C_MAIN=1)
    endif()
  endfunction()

  enable_testing()
  add_subdirectory(tests/cpp)
  add_subdirectory(examples)
endif()
