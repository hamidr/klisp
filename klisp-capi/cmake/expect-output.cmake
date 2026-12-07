# Runs PROGRAM and fails unless it exits 0, writes nothing to stderr and
# prints exactly the contents of EXPECTED.
# Usage: cmake -DPROGRAM=<path> -DEXPECTED=<file> -P expect-output.cmake
foreach(required IN ITEMS PROGRAM EXPECTED)
  if(NOT DEFINED ${required})
    message(FATAL_ERROR "expect-output.cmake needs -D${required}=...")
  endif()
endforeach()

execute_process(
  COMMAND "${PROGRAM}"
  OUTPUT_VARIABLE actual
  ERROR_VARIABLE errors
  RESULT_VARIABLE exit_code)
file(READ "${EXPECTED}" expected)

if(NOT exit_code STREQUAL "0")
  message(FATAL_ERROR "${PROGRAM} exited with ${exit_code}\n--- stderr\n${errors}\n--- stdout\n${actual}")
endif()
if(NOT errors STREQUAL "")
  message(FATAL_ERROR "${PROGRAM} wrote to stderr:\n${errors}")
endif()
if(NOT actual STREQUAL expected)
  message(FATAL_ERROR "${PROGRAM} output differs from ${EXPECTED}\n--- expected\n${expected}--- actual\n${actual}--- end")
endif()
message(STATUS "${PROGRAM} output matches ${EXPECTED}")
