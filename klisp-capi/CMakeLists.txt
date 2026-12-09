cmake_minimum_required(VERSION 3.21)

file(STRINGS "${CMAKE_CURRENT_LIST_DIR}/Cargo.toml" klisp_version_line REGEX "^version = \"[^\"]+\"$" LIMIT_COUNT 1)
string(REGEX REPLACE "^version = \"([^\"]+)\"$" "\\1" klisp_version "${klisp_version_line}")

project(klisp_capi VERSION ${klisp_version} LANGUAGES C CXX)

include(GNUInstallDirs)
include(CMakePackageConfigHelpers)

option(KLISP_SANITIZE "Build C and C++ targets with AddressSanitizer and UndefinedBehaviorSanitizer" OFF)
option(KLISP_BUILD_TESTS "Build the klisp.hpp ctest suite" ${PROJECT_IS_TOP_LEVEL})
option(KLISP_NO_DEFAULT_FEATURES "Build klisp-capi without its default Cargo features" OFF)
set(KLISP_FEATURES "" CACHE STRING
    "Comma-separated Cargo features of klisp-capi to enable (io, macros, modules, include, fs-loader, pipe)")

find_program(KLISP_CARGO cargo REQUIRED)
find_program(KLISP_CBINDGEN cbindgen)

set(klisp_feature_flags)
if(KLISP_NO_DEFAULT_FEATURES)
  list(APPEND klisp_feature_flags --no-default-features)
endif()
if(NOT KLISP_FEATURES STREQUAL "")
  list(APPEND klisp_feature_flags --features "${KLISP_FEATURES}")
endif()

set(KLISP_CARGO_TARGET_DIR "${CMAKE_CURRENT_BINARY_DIR}/cargo")
set(klisp_release_configs Release,RelWithDebInfo,MinSizeRel)
set(KLISP_CARGO_PROFILE "$<IF:$<CONFIG:${klisp_release_configs}>,release,dev>")
set(KLISP_CARGO_PROFILE_DIR "$<IF:$<CONFIG:${klisp_release_configs}>,release,debug>")
set(klisp_cargo_output_dir "${KLISP_CARGO_TARGET_DIR}/${KLISP_CARGO_PROFILE_DIR}")
set(KLISP_STATIC_LIBRARY
    "${klisp_cargo_output_dir}/${CMAKE_STATIC_LIBRARY_PREFIX}klisp_capi${CMAKE_STATIC_LIBRARY_SUFFIX}")
set(klisp_shared_file "${CMAKE_SHARED_LIBRARY_PREFIX}klisp_capi${CMAKE_SHARED_LIBRARY_SUFFIX}")
set(KLISP_SHARED_LIBRARY "${klisp_cargo_output_dir}/${klisp_shared_file}")

if(APPLE)
  set(klisp_default_native_libs System c m)
  set(klisp_shared_installed_file "${klisp_shared_file}")
  set(KLISP_SHARED_LIBRARY_SONAME "@rpath/${klisp_shared_file}")
  set(klisp_shared_link_arg "link-arg=-Wl,-install_name,${KLISP_SHARED_LIBRARY_SONAME}")
elseif(UNIX)
  set(klisp_default_native_libs gcc_s util rt pthread m dl c)
  set(klisp_shared_installed_file "${klisp_shared_file}.${PROJECT_VERSION_MAJOR}.${PROJECT_VERSION_MINOR}")
  set(KLISP_SHARED_LIBRARY_SONAME "${klisp_shared_installed_file}")
  set(klisp_shared_link_arg "link-arg=-Wl,-soname,${KLISP_SHARED_LIBRARY_SONAME}")
else()
  message(FATAL_ERROR "klisp-capi supports Linux and macOS (ADR-031 Decision 11)")
endif()
set(KLISP_NATIVE_LIBS "${klisp_default_native_libs}" CACHE STRING
    "System libraries the Rust staticlib needs, as rustc lists them with --print native-static-libs")

set(klisp_shared_soname_link)
set(klisp_shared_soname_command)
if(NOT klisp_shared_installed_file STREQUAL klisp_shared_file)
  set(klisp_shared_soname_link "${klisp_cargo_output_dir}/${klisp_shared_installed_file}")
  set(klisp_shared_soname_command
      COMMAND "${CMAKE_COMMAND}" -E create_symlink "${klisp_shared_file}" "${klisp_shared_soname_link}")
endif()

add_custom_target(klisp_cargo ALL
  COMMAND "${CMAKE_COMMAND}" -E env "CARGO_TARGET_DIR=${KLISP_CARGO_TARGET_DIR}"
          "${KLISP_CARGO}" rustc --manifest-path "${CMAKE_CURRENT_SOURCE_DIR}/Cargo.toml"
          --lib --profile "${KLISP_CARGO_PROFILE}" ${klisp_feature_flags}
          -- -C "${klisp_shared_link_arg}"
  ${klisp_shared_soname_command}
  BYPRODUCTS "${KLISP_STATIC_LIBRARY}" "${KLISP_SHARED_LIBRARY}" ${klisp_shared_soname_link}
  WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
  USES_TERMINAL
  VERBATIM
  COMMENT "Building klisp-capi with cargo")

set(KLISP_INCLUDE_DIR "${CMAKE_CURRENT_BINARY_DIR}/include")
set(klisp_header "${KLISP_INCLUDE_DIR}/klisp.h")
if(KLISP_CBINDGEN)
  find_program(KLISP_BASH bash REQUIRED)
  file(GLOB_RECURSE klisp_rust_sources CONFIGURE_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/src/*.rs")
  add_custom_command(OUTPUT "${klisp_header}"
    COMMAND "${CMAKE_COMMAND}" -E env "CARGO=${KLISP_CARGO}" "CBINDGEN=${KLISP_CBINDGEN}"
            "${KLISP_BASH}" "${CMAKE_CURRENT_SOURCE_DIR}/scripts/gen-header.sh"
            --out "${klisp_header}" ${klisp_feature_flags}
    DEPENDS ${klisp_rust_sources} Cargo.toml cbindgen.toml scripts/gen-header.sh
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
    VERBATIM
    COMMENT "Generating klisp.h for this build's Cargo features")
elseif(klisp_feature_flags)
  message(FATAL_ERROR
    "KLISP_NO_DEFAULT_FEATURES and KLISP_FEATURES need cbindgen to generate a klisp.h for that "
    "feature set; the committed include/klisp.h describes the default features only. Put cbindgen "
    "on PATH or set KLISP_CBINDGEN.")
else()
  configure_file(include/klisp.h "${klisp_header}" COPYONLY)
endif()
configure_file(include/klisp.hpp "${KLISP_INCLUDE_DIR}/klisp.hpp" COPYONLY)
add_custom_target(klisp_headers ALL DEPENDS "${klisp_header}")

add_library(klisp INTERFACE)
add_library(klisp::klisp ALIAS klisp)
target_include_directories(klisp INTERFACE "${KLISP_INCLUDE_DIR}")
target_link_libraries(klisp INTERFACE "${KLISP_STATIC_LIBRARY}" ${KLISP_NATIVE_LIBS})
add_dependencies(klisp klisp_cargo klisp_headers)

add_library(klisp::klisp_shared SHARED IMPORTED GLOBAL)
set_target_properties(klisp::klisp_shared PROPERTIES
  IMPORTED_LOCATION "${KLISP_CARGO_TARGET_DIR}/debug/${klisp_shared_file}"
  IMPORTED_SONAME "${KLISP_SHARED_LIBRARY_SONAME}"
  INTERFACE_INCLUDE_DIRECTORIES "${KLISP_INCLUDE_DIR}")
string(TOUPPER "${klisp_release_configs}" klisp_release_configs_upper)
string(REPLACE "," ";" klisp_release_configs_upper "${klisp_release_configs_upper}")
foreach(config IN LISTS klisp_release_configs_upper)
  set_target_properties(klisp::klisp_shared PROPERTIES
    IMPORTED_LOCATION_${config} "${KLISP_CARGO_TARGET_DIR}/release/${klisp_shared_file}")
endforeach()
add_dependencies(klisp::klisp_shared klisp_cargo klisp_headers)

install(FILES "${KLISP_STATIC_LIBRARY}" DESTINATION "${CMAKE_INSTALL_LIBDIR}")
install(PROGRAMS "${KLISP_SHARED_LIBRARY}" DESTINATION "${CMAKE_INSTALL_LIBDIR}"
        RENAME "${klisp_shared_installed_file}")
if(klisp_shared_soname_link)
  set(klisp_install_link "${CMAKE_CURRENT_BINARY_DIR}/install-link/${klisp_shared_file}")
  file(MAKE_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/install-link")
  file(CREATE_LINK "${klisp_shared_installed_file}" "${klisp_install_link}" SYMBOLIC)
  install(FILES "${klisp_install_link}" DESTINATION "${CMAKE_INSTALL_LIBDIR}")
endif()
install(FILES "${klisp_header}" "${KLISP_INCLUDE_DIR}/klisp.hpp" DESTINATION "${CMAKE_INSTALL_INCLUDEDIR}")

set(KLISP_INSTALL_CMAKEDIR "${CMAKE_INSTALL_LIBDIR}/cmake/klisp" CACHE STRING
    "Install directory of klispConfig.cmake, relative to the prefix")
configure_package_config_file(cmake/klispConfig.cmake.in "${CMAKE_CURRENT_BINARY_DIR}/klispConfig.cmake"
  INSTALL_DESTINATION "${KLISP_INSTALL_CMAKEDIR}"
  PATH_VARS CMAKE_INSTALL_LIBDIR CMAKE_INSTALL_INCLUDEDIR)
write_basic_package_version_file("${CMAKE_CURRENT_BINARY_DIR}/klispConfigVersion.cmake"
  COMPATIBILITY SameMinorVersion)
install(FILES "${CMAKE_CURRENT_BINARY_DIR}/klispConfig.cmake"
              "${CMAKE_CURRENT_BINARY_DIR}/klispConfigVersion.cmake"
        DESTINATION "${KLISP_INSTALL_CMAKEDIR}")

function(klisp_pkgconfig_dir out dir)
  if(IS_ABSOLUTE "${dir}")
    set(${out} "${dir}" PARENT_SCOPE)
  else()
    set(${out} "\${prefix}/${dir}" PARENT_SCOPE)
  endif()
endfunction()
set(klisp_pkgconfig_install_dir "${CMAKE_INSTALL_LIBDIR}/pkgconfig")
if(IS_ABSOLUTE "${klisp_pkgconfig_install_dir}")
  set(KLISP_PC_PREFIX "${CMAKE_INSTALL_PREFIX}")
else()
  file(RELATIVE_PATH klisp_pc_up "/prefix/${klisp_pkgconfig_install_dir}" "/prefix")
  string(REGEX REPLACE "/$" "" klisp_pc_up "${klisp_pc_up}")
  set(KLISP_PC_PREFIX "\${pcfiledir}/${klisp_pc_up}")
endif()
klisp_pkgconfig_dir(KLISP_PC_LIBDIR "${CMAKE_INSTALL_LIBDIR}")
klisp_pkgconfig_dir(KLISP_PC_INCLUDEDIR "${CMAKE_INSTALL_INCLUDEDIR}")
list(TRANSFORM KLISP_NATIVE_LIBS PREPEND "-l" OUTPUT_VARIABLE klisp_pc_native_flags)
list(JOIN klisp_pc_native_flags " " KLISP_PC_LIBS_PRIVATE)
configure_file(cmake/klisp.pc.in "${CMAKE_CURRENT_BINARY_DIR}/klisp.pc" @ONLY)
install(FILES "${CMAKE_CURRENT_BINARY_DIR}/klisp.pc" DESTINATION "${klisp_pkgconfig_install_dir}")

if(KLISP_SANITIZE)
  set(klisp_sanitize_flags -g -fsanitize=address,undefined -fno-sanitize-recover=undefined
      -fno-omit-frame-pointer)
  add_compile_options(${klisp_sanitize_flags})
  add_link_options(${klisp_sanitize_flags})
endif()

if(KLISP_BUILD_TESTS)
  find_package(Threads REQUIRED)
  if(KLISP_SANITIZE)
    set(klisp_min_stack_environment "KLISP_TEST_STACK_BYTES=min_asan")
  else()
    set(klisp_min_stack_environment
        "KLISP_TEST_STACK_BYTES=$<IF:$<CONFIG:${klisp_release_configs}>,min,min_debug>")
  endif()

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
