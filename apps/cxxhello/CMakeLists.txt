# SPDX-License-Identifier: GPL-3.0-only
# An ordinary CMake project: nothing in it knows about SexOS. Configured with
#   cmake -DCMAKE_TOOLCHAIN_FILE=sdk/cmake/sexos-toolchain.cmake
# it builds a finished SexOS program (scripts/build_sysroot_program.sh does this for
# the image). Ported games and libraries build the same way.
cmake_minimum_required(VERSION 3.20)
project(cxxhello C CXX)
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

# Configure-time checks link real test programs, as on any other system.
include(CheckCXXSourceRuns OPTIONAL)
include(CheckCXXSymbolExists)
include(CheckCXXSourceCompiles)
check_cxx_symbol_exists(openat "fcntl.h" HAVE_OPENAT)
check_cxx_source_compiles("#include <thread>\nint main(){std::thread t([]{});t.join();}" HAVE_STD_THREAD)
if(NOT HAVE_OPENAT OR NOT HAVE_STD_THREAD)
  message(FATAL_ERROR "link checks against the SexOS sysroot failed")
endif()

add_executable(cxxhello hello.cpp shapes.cpp posix_more.c)
target_compile_options(cxxhello PRIVATE -Wall -Werror)
