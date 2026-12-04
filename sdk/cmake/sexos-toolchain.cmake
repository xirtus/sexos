# SPDX-License-Identifier: GPL-2.0-or-later OR MIT
# CMake toolchain for C and C++ programs on SexOS (ordinary programs, the
# x86_64-sex-std.json target): clang, musl's C headers over sex-libc, and LLVM's
# libc++ / libc++abi / libunwind built by scripts/build_libcxx.sh, with exceptions
# and RTTI.
#
#   cmake -S my-project -B build -G Ninja \
#     -DCMAKE_TOOLCHAIN_FILE=/path/to/sexos/sdk/cmake/sexos-toolchain.cmake
#
# What it makes: static libraries and object files. A SexOS program is linked by a
# small Rust launcher crate (cargo, x86_64-sex-std.json) that starts the C/C++ `main`
# on sex-libc: see apps/cxxhello (build.rs runs CMake, renames `main` to
# `sex_c_main` with llvm-objcopy, and links `-lc++ -lc++abi`). So build your program
# as `add_library(name STATIC ...)`; try-compiles also make static libraries.
#
# C++ is for programs outside the core system (games, DXVK, Mesa, ported engines),
# each sandboxed in its own run: docs/DESIGN_GUARDRAILS.md section 7.
#
#   SEXOS_LIBCXX   where build_libcxx.sh installed (default: <checkout>/target/libcxx)
#
# In CMake code, `SEXOS` is true. In C and C++, `__sexos__` is defined.
set(CMAKE_SYSTEM_NAME Generic)
set(CMAKE_SYSTEM_PROCESSOR x86_64)
set(SEXOS TRUE)
set(UNIX TRUE) # POSIX-shaped C library: lets portable projects take their POSIX paths

get_filename_component(_sexos_root "${CMAKE_CURRENT_LIST_DIR}/../.." ABSOLUTE)
if(NOT SEXOS_LIBCXX)
  if(DEFINED ENV{SEXOS_LIBCXX})
    set(SEXOS_LIBCXX "$ENV{SEXOS_LIBCXX}")
  else()
    set(SEXOS_LIBCXX "${_sexos_root}/target/libcxx")
  endif()
endif()
set(SEXOS_LIBCXX "${SEXOS_LIBCXX}" CACHE PATH "libc++ for SexOS (scripts/build_libcxx.sh)")
# try_compile projects read the toolchain file again: hand them the same paths.
list(APPEND CMAKE_TRY_COMPILE_PLATFORM_VARIABLES SEXOS_LIBCXX)
if(NOT EXISTS "${SEXOS_LIBCXX}/lib/libc++.a")
  message(FATAL_ERROR "libc++ for SexOS not found in ${SEXOS_LIBCXX}: run scripts/build_libcxx.sh")
endif()

find_program(SEXOS_CLANG clang REQUIRED)
find_program(SEXOS_CLANGXX clang++ REQUIRED)
set(CMAKE_C_COMPILER "${SEXOS_CLANG}")
set(CMAKE_CXX_COMPILER "${SEXOS_CLANGXX}")
set(CMAKE_ASM_COMPILER "${SEXOS_CLANG}")
set(CMAKE_C_COMPILER_TARGET x86_64-unknown-none-elf)
set(CMAKE_CXX_COMPILER_TARGET x86_64-unknown-none-elf)
set(CMAKE_ASM_COMPILER_TARGET x86_64-unknown-none-elf)
foreach(tool ar ranlib nm objcopy strip)
  string(TOUPPER "${tool}" up)
  find_program(SEXOS_LLVM_${up} llvm-${tool})
  if(SEXOS_LLVM_${up})
    set(CMAKE_${up} "${SEXOS_LLVM_${up}}" CACHE FILEPATH "" FORCE)
  endif()
endforeach()

execute_process(COMMAND "${SEXOS_CLANG}" -print-resource-dir OUTPUT_VARIABLE _sexos_resource OUTPUT_STRIP_TRAILING_WHITESPACE)

# Program code: position independent (programs load anywhere), SSE2 but no AVX
# (x86_64-sex-std.json keeps the vector unit state SexOS saves), no red zone, and
# sections the launcher's link can drop when unused.
set(_sexos_flags "-fPIC -msse2 -mno-avx -mno-red-zone -fno-stack-protector -ffunction-sections -fdata-sections -D_GNU_SOURCE -D__sexos__")
set(_sexos_c_inc "-nostdinc -isystem ${_sexos_resource}/include -isystem ${SEXOS_LIBCXX}/include-c")
# libc++'s headers first: they wrap the C headers of the same names.
set(_sexos_cxx_inc "-nostdinc -nostdinc++ -isystem ${SEXOS_LIBCXX}/include/c++/v1 -isystem ${_sexos_resource}/include -isystem ${SEXOS_LIBCXX}/include-c")
set(CMAKE_C_FLAGS_INIT "${_sexos_flags} ${_sexos_c_inc}")
set(CMAKE_CXX_FLAGS_INIT "${_sexos_flags} ${_sexos_cxx_inc}")
set(CMAKE_ASM_FLAGS_INIT "${_sexos_flags} ${_sexos_c_inc}")

set(CMAKE_TRY_COMPILE_TARGET_TYPE STATIC_LIBRARY)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)
set(BUILD_SHARED_LIBS OFF CACHE BOOL "SexOS programs are single static images" FORCE)
set(CMAKE_FIND_LIBRARY_SUFFIXES .a)
set(CMAKE_FIND_ROOT_PATH "${SEXOS_LIBCXX}")
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_PACKAGE ONLY)
