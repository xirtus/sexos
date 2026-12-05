# SPDX-License-Identifier: GPL-2.0-or-later OR MIT
# Checks the SexOS Meson cross file: a C and C++ program, a static library, a
# compiler check, a dependency found through x86_64-sexos-pkg-config (ICU when the
# sysroot has it). Built by .github/workflows/sysroot.yml.
project('sexos-meson-smoke', 'c', 'cpp', default_options: ['cpp_std=c++20'])
assert(host_machine.system() == 'sexos', 'the cross file names the system sexos')
cc = meson.get_compiler('c')
assert(cc.has_function('strlcpy', prefix: '#include <string.h>'), 'sysroot C library links strlcpy')
assert(cc.has_header('semaphore.h'))
lib = static_library('smoke', 'lib.c')
icu = dependency('icu-uc', required: false, static: true)
executable('smoke', 'main.cpp', link_with: lib, dependencies: icu.found() ? [icu] : [])
