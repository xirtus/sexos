# SPDX-License-Identifier: GPL-3.0-only
# An ordinary CMake project: nothing in it knows about SexOS. Configure it with
#   cmake -DCMAKE_TOOLCHAIN_FILE=sdk/cmake/sexos-toolchain.cmake
# and the result is a static library holding main(), which a launcher crate links
# (apps/cxxhello/build.rs). Ported games and libraries build the same way.
cmake_minimum_required(VERSION 3.20)
project(cxxhello CXX)
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
add_library(cxxhello STATIC hello.cpp shapes.cpp)
target_compile_options(cxxhello PRIVATE -Wall -Werror)
install(TARGETS cxxhello ARCHIVE DESTINATION lib)
