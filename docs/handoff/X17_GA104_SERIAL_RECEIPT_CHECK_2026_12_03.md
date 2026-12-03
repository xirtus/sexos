# x17 GA104 serial receipt check

Use the [host checker](../../scripts/x17_ga104_serial_receipt.py) on
unfiltered serial from separate x17 boots of signed v179 (fresh VAS),
v182 (C56F allocation only), and v181 (golden promotion and C797
initialization), in that order. Keep each boot's original serial file,
its corresponding signed release bundle and the independent record of
which image booted. Python 3.11 or later is required.

```sh
python3 scripts/x17_ga104_serial_receipt.py \
  --v179 /path/to/v179/sexos-boot.img /path/to/v179.serial \
  --v182 /path/to/v182/sexos-boot.img /path/to/v182.serial \
  --v181 /path/to/v181/sexos-boot.img /path/to/v181.serial \
  > /path/to/ga104-receipt-result.json
```

For an incremental check, supply only the available prefix of that chain.
Exit 0 means every supplied stage passed. `complete_chain` is true only
when all three passed. Exit 1 returns a JSON stop reason and stops the
dependent stages. Successful stages report the image and original serial
SHA-256 values, the terminal line, and the raw control-body hashes.
Verification reads the image and serial files without modifying them.

The checker pins the signed image digests and joins the ordered serial
records within each boot. It requires the source's first-epoch x17
identity and a single PD53 epoch-one record before native GA104 GSP ready.
The boot and later VT-d checkpoints must remain clean on the same domain.
The VAS table range must fit inside the logged host VRAM aperture, both
32-byte root dumps must encode the planned PD2 pointer, and the complete
reserved-PDE reply must echo the request. The PD1 slot is reported as the
observed value. Zero can pass. v182 and v181 also require the correlated
C56F allocation telemetry and approved changed-word offsets. v182
requires its allocation-only park record. v181 requires the full 560-byte
promotion parameter capture with the matching client, channel and entry
count. It checks the logged KGR sizes, including page-rounded MAIN sizing,
against the initialized parameter sizes and mapped reservations. Mapped
ranges must stay within the 8,192-page limit and remain physically
disjoint from one another and from the local page tables. The GPU VA of
each mapped range must equal the prior end rounded up to its required
alignment. Nonmapped ID 10 consumes no GPU VA. The full stage
also requires a correlated promotion receipt and the identified C797 RM_FREE
reply for the fresh client and object.

The parser flags missing or truncated records, wrong image or epoch, RM
status 31, GSP failures, VT-d faults and PD53 crash or quarantine.
It checks the available DMA-onset fault fields even when ancillary fields
are cut off. It keeps scheduling
and the installed RAMIN/PDB unverified. Signed v181 at `89c8f5e70` emits
`scheduled=0` for the path with zero explicit schedule RPCs. Signed v182
at `1bf6e4c77` emits `schedule_rpc=none`.
A positive scheduling or PDB assertion on a fresh diagnostic record is
a stop. A coherent sequence does not qualify a new GPU epoch, channel
execution, or DMA retirement.

The pinned image digest checks the supplied file. It does not attest
which image the target actually booted or cryptographically link a raw
log to that file. Use the signed release verifier and the independent
boot/load custody record for that linkage. The 132-page checks rely on
the driver's verification receipts. The serial carries root slices and
the control bodies, with no full table-page dump. A stopped or
truncated capture cannot fill in unobserved records.

The test suite includes synthetic complete and negative cases, a
byte-for-byte comparison with the archived R535 v6 control frame, and
the archived v159 status-31 witness. The staged v179/v182/v181 QEMU fallback
logs have no native GA104 receipt and stop as incomplete. A complete
native pass from any of the three signed images remains pending.
