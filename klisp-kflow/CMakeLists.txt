cmake_minimum_required(VERSION 3.20)
project(klisp_kflow VERSION 0.1.0 LANGUAGES CXX)

option(KLISP_KFLOW_BUILD_TESTS "Build klisp-kflow test suite" ON)
option(KLISP_KFLOW_SANITIZE "Enable ASan and UBSan" OFF)
option(KLISP_KFLOW_NO_EXCEPTIONS "Compile with -fno-exceptions" ON)
set(KFLOW_SOURCE_DIR "" CACHE PATH "Path to kflow source directory")
set(KLISP_CAPI_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../klisp-capi" CACHE PATH "Path to klisp-capi directory")

if(NOT KFLOW_SOURCE_DIR)
  message(FATAL_ERROR "Set -DKFLOW_SOURCE_DIR=/path/to/kflow")
endif()

set(KFLOW_BUILD_TESTS OFF CACHE BOOL "" FORCE)
set(KFLOW_SANITIZE ${KLISP_KFLOW_SANITIZE} CACHE BOOL "" FORCE)
set(KFLOW_NO_EXCEPTIONS ${KLISP_KFLOW_NO_EXCEPTIONS} CACHE BOOL "" FORCE)
add_subdirectory("${KFLOW_SOURCE_DIR}" "${CMAKE_CURRENT_BINARY_DIR}/kflow")

find_library(KLISP_CAPI_LIB
  NAMES klisp_capi klisp
  PATHS
    "${KLISP_CAPI_DIR}/target/release"
    "${KLISP_CAPI_DIR}/target/debug"
    "${KLISP_CAPI_DIR}/build"
  NO_DEFAULT_PATH
  REQUIRED
)

add_library(klisp_kflow INTERFACE)
add_library(klisp::kflow ALIAS klisp_kflow)
target_include_directories(klisp_kflow INTERFACE
  "${CMAKE_CURRENT_SOURCE_DIR}/include"
  "${KLISP_CAPI_DIR}/include"
)
target_link_libraries(klisp_kflow INTERFACE kflow::kflow "${KLISP_CAPI_LIB}")
target_compile_features(klisp_kflow INTERFACE cxx_std_20)

if(KLISP_KFLOW_BUILD_TESTS)
  enable_testing()
  add_executable(test_klisp_kflow tests/test_klisp_kflow.cpp)
  target_link_libraries(test_klisp_kflow PRIVATE klisp::kflow)
  if(CMAKE_CXX_COMPILER_ID MATCHES "Clang|GNU")
    target_compile_options(test_klisp_kflow PRIVATE -Wall -Wextra -Wpedantic)
    if(KLISP_KFLOW_NO_EXCEPTIONS)
      target_compile_options(test_klisp_kflow PRIVATE -fno-exceptions)
    endif()
    if(KLISP_KFLOW_SANITIZE)
      target_compile_options(test_klisp_kflow PRIVATE -fsanitize=address,undefined -fno-omit-frame-pointer)
      target_link_options(test_klisp_kflow PRIVATE -fsanitize=address,undefined)
    endif()
  endif()
  add_test(NAME test_klisp_kflow COMMAND test_klisp_kflow)
endif()
