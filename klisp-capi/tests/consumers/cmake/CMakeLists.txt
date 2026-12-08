cmake_minimum_required(VERSION 3.21)

project(klisp_consumer_cmake LANGUAGES CXX)

option(KLISP_CONSUMER_SHARED "Link klisp::klisp_shared instead of the static klisp::klisp" OFF)
set(KLISP_CONSUMER_SOURCE_DIR "" CACHE PATH
    "Build klisp-capi from this source tree with add_subdirectory instead of find_package")

if(KLISP_CONSUMER_SOURCE_DIR)
  add_subdirectory("${KLISP_CONSUMER_SOURCE_DIR}" klisp-capi)
else()
  find_package(klisp REQUIRED)
endif()

add_executable(klisp_consumer_cmake main.cpp)
set_target_properties(klisp_consumer_cmake PROPERTIES
  CXX_STANDARD 17
  CXX_STANDARD_REQUIRED ON
  CXX_EXTENSIONS OFF)
target_compile_options(klisp_consumer_cmake PRIVATE -Wall -Wextra -Werror -pedantic)
if(KLISP_CONSUMER_SHARED)
  target_link_libraries(klisp_consumer_cmake PRIVATE klisp::klisp_shared)
else()
  target_link_libraries(klisp_consumer_cmake PRIVATE klisp::klisp)
endif()
