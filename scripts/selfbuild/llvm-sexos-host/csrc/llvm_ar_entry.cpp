// SPDX-License-Identifier: GPL-3.0-only
// Entry bridge from SexOS Rust wrapper into llvm-ar's generated driver entry point.
#include "llvm/Support/InitLLVM.h"
#include "llvm/Support/LLVMDriver.h"

int llvm_ar_main(int argc, char **argv, const llvm::ToolContext &ToolContext);

extern "C" int sexos_llvm_ar_entry(int argc, char **argv) {
  llvm::InitLLVM X(argc, argv, /*InstallPipeSignalExitHandler=*/false);
  return llvm_ar_main(argc, argv, {argv[0], nullptr, false});
}
