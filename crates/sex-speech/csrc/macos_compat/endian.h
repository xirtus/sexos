/* SPDX-License-Identifier: GPL-3.0-only
 *
 * macOS compatibility shim for Linux/musl <endian.h>, included only when
 * building host tests on macOS (see build.rs).
 */
#ifndef SEXOS_MACOS_COMPAT_ENDIAN_H
#define SEXOS_MACOS_COMPAT_ENDIAN_H

#include <machine/endian.h>
#include <libkern/OSByteOrder.h>

#ifndef htobe16
#define htobe16(x) OSSwapHostToBigInt16(x)
#define htole16(x) OSSwapHostToLittleInt16(x)
#define be16toh(x) OSSwapBigToHostInt16(x)
#define le16toh(x) OSSwapLittleToHostInt16(x)

#define htobe32(x) OSSwapHostToBigInt32(x)
#define htole32(x) OSSwapHostToLittleInt32(x)
#define be32toh(x) OSSwapBigToHostInt32(x)
#define le32toh(x) OSSwapLittleToHostInt32(x)

#define htobe64(x) OSSwapHostToBigInt64(x)
#define htole64(x) OSSwapHostToLittleInt64(x)
#define be64toh(x) OSSwapBigToHostInt64(x)
#define le64toh(x) OSSwapLittleToHostInt64(x)
#endif

#endif
