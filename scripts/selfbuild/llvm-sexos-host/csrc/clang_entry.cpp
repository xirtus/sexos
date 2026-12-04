// SPDX-License-Identifier: GPL-3.0-only
// Entry bridge from SexOS Rust wrapper into Clang's generated driver entry point.
#include "llvm/Support/InitLLVM.h"
#include "llvm/Support/LLVMDriver.h"

int clang_main(int argc, char **argv, const llvm::ToolContext &ToolContext);

extern "C" int sexos_clang_entry(int argc, char **argv, const char *prepend_arg) {
  llvm::InitLLVM X(argc, argv, /*InstallPipeSignalExitHandler=*/false);
  bool needs_prepend = (prepend_arg != nullptr && prepend_arg[0] != '\0');
  return clang_main(argc, argv, {argv[0], prepend_arg, needs_prepend});
}
