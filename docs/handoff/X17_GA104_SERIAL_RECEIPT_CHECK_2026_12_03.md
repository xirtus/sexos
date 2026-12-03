# x17 GA104 serial receipt check

Use the [host checker](../../scripts/x17_ga104_serial_receipt.py) on
unfiltered serial from separate x17 boots of signed v179 (fresh VAS),
v182 (golden C56F allocation only), and v181 (golden promotion and C797
initialization), in that order. After those pass, the checker also accepts
v183 (ordinary child C56F allocation only), v184 (ordinary child BIND
only), v185 (ordinary child SCHEDULE only), v186 (ordinary child
PROMOTE_CTX only), v187 (ordinary child C7C0 allocation only), and
v188 (ordinary child USERD/CHRAM observation), and v189 (no-submit token
RPC), and v191 (shader-free C7C0 control), in that order. The graphics branch follows the same prerequisite
sequence through v186 and then checks v190 (ordinary child C797 allocation
only). It can be checked independently of v187–v189.
Keep each boot's original serial file,
its corresponding signed release bundle and the independent record of
which image booted. Python 3.11 or later is required.

```sh
python3 scripts/x17_ga104_serial_receipt.py \
  --v179 /path/to/v179/sexos-boot.img /path/to/v179.serial \
  --v182 /path/to/v182/sexos-boot.img /path/to/v182.serial \
  --v181 /path/to/v181/sexos-boot.img /path/to/v181.serial \
  --v183 /path/to/v183/sexos-boot.img /path/to/v183.serial \
  --v184 /path/to/v184/sexos-boot.img /path/to/v184.serial \
  --v185 /path/to/v185/sexos-boot.img /path/to/v185.serial \
  --v186 /path/to/v186/sexos-boot.img /path/to/v186.serial \
  --v187 /path/to/v187/sexos-boot.img /path/to/v187.serial \
  --v188 /path/to/v188/sexos-boot.img /path/to/v188.serial \
  --v189 /path/to/v189/sexos-boot.img /path/to/v189.serial \
  --v191 /path/to/v191/sexos-boot.img /path/to/v191.serial \
  > /path/to/ga104-receipt-result.json
```

To check the graphics branch, supply the same arguments through `--v186`
and add `--v190 IMAGE SERIAL`. The checker can process both branches in
one invocation. A failure after v186 on one branch does not block the
other branch's receipt. The overall status still reports any supplied
failure.

For an incremental check, supply only the available prefix of that chain.
Exit 0 means every supplied stage passed. `complete_chain` covers the
golden three-stage chain by default, extends through v184 when v183
or v184 is requested, and extends through v185, v186, v187, v188, v189, or v191 when requested.
`complete_golden_chain`, `complete_child_chain`,
`complete_schedule_chain`, `complete_promotion_chain`,
`complete_c7c0_chain`, `complete_userd_chain`, and `complete_token_chain` identify the completed compute and shared sequences. `complete_compute_control_chain`
requires a passing v191 receipt and the full compute chain through v189. `complete_graphics_c797_chain`
reports the independent v186-to-v190 branch with its full prerequisites.
When v190 is supplied, `complete_chain` also requires that branch. Exit 1
returns a JSON stop reason and stops the dependent stages. Successful
stages report the pinned source commit, image and original serial SHA-256
values, the terminal line, and the raw control-body hashes.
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

v183 and v184 are pinned to source `99b6c7c42`. Each repeats the
complete golden path before starting the child. The checker joins
child MAIN/PATCH zeroing, correlated RM tree, verified 132-page VAS
and retained table range, C56F allocation telemetry, GR0 runlist and
CHID, and the image-specific terminal. The GR0 route must follow the
class and clean VT-d preflight and carry the source-qualified BAR,
CHRAM, channel count and PBDMA geometry. The route precedes the KGR
context records. A second clean VT-d checkpoint follows those records
and precedes the golden zeroing receipt. C56F allocation differences at
the two permitted offsets must show the request bytes as zero. For v184 it also requires the
first quiet qualification, a correlated four-byte BIND reply for GR0
engine 1 on the same child channel, then the second quiet interval in
the bound terminal. The child receipts summarize the driver's successful
RM-event and same-domain VT-d quiet checks. The image does not export
per-poll counters or the full child RM bodies. The JSON reports the quiet
intervals as driver-reported, along with raw CHRAM. The checker stops on
an all-ones CHRAM observation because it can be an unreadable MMIO sample.
Installed child PDB, hardware scheduling and compute execution remain
unverified.

Signed v185 is pinned to `1784cfd55`. It repeats the golden and child
C56F/BIND receipts in its own epoch. The SCHEDULE attempt follows the
BIND quiet wait, uses the same child client, channel, engine, runlist and
CHID, and must have a correlated reply for `0xa06f0103` with a two-byte
`0100` echo. The final marker reports a further 250 ms quiet interval,
acknowledged SCHEDULE, and retained backing.

Signed v186 is pinned to `a0fd2938d` and requires a complete physical v185
capture first. In its own serial, the repeated SCHEDULE acknowledgment must
precede one ordinary promotion attempt, with the original child client,
subdevice, VAS and channel. Require the correlated `0x2080012b` status-zero
reply with `params=560 entries=8 echo=exact`, then the driver-reported
250 ms checkpoint and retained terminal on the same child runlist and
CHID. The exact-echo marker reports a check performed inside the driver.
The serial does not include the raw ordinary promotion frame. Installed
PDB, hardware scheduling and execution remain unverified, including when
the promotion RPC is acknowledged.

Signed v187 is pinned to `b855bea46` and requires the complete physical
v186 chain first. In its own serial, the correlated ordinary promotion
reply must precede one C7C0 allocation attempt. The attempt names the
retained child client, VAS, channel, and object `0xbeff00c0`. The exact
reply must identify the same client, channel, and object with class
`0xc7c0`, status zero, zero parameters, a 32-byte body and exact
correlated echo. The retained terminal must identify that same owner,
runlist and CHID, report a 250 ms quiet window, and record
`c7c0=allocated submission=none`. The C7C0 result is an RM allocation
receipt. Hardware PDB installation, scheduling, GPFIFO execution and
compute results remain unverified.

Signed v188 is pinned to `9a31f3d6e` and requires the complete physical
v187 chain first. In its own serial, it repeats the C7C0 attempt and
correlated reply, then emits exactly one `fresh_userd` terminal after the
driver's 250 ms quiet check. That terminal identifies the same client,
VAS, channel, C7C0 object, runlist and CHID, with a readable 32-bit raw
CHRAM word, raw USERD GET and PUT, and
`token_rpc=none backing=retained submission=none`. The observer reads
raw 32-bit indices. The parser conservatively qualifies GET and PUT
against the pinned 512-entry ring, allowing values from 0 through 511
independently. The terminal provides driver-reported evidence of the
quiet check. CHRAM and USERD reads are sequential observations.
Hardware PDB installation, scheduling, and execution remain unverified.

Signed v189 is pinned to `4d8846b12` and requires the complete physical
v188 chain. It repeats the C7C0 allocation and identifies the same
retained child and route before the token operation. The parser checks
the enabled, idle CHRAM and zero GET/PUT pre-state, reconstructs the
ordered RM body rows, checks their SHA-256 digests, and correlates the
returned token and PF candidate against the exact request and reply.
The success marker follows a second enabled, idle CHRAM sample, zero
GET/PUT, and a driver-reported 250 ms quiet check. A valid conflicting
nonzero token stops with retained backing and no submission. An
unavailable RM reply following a transport error stops with the request
digest and the available post-state evidence. Request rows alone do not
prove transport enqueue. Doorbell notification, installed PDB, hardware
scheduling, execution, and retirement remain unverified.

Signed v190 is pinned to `5095ddc23` and requires the complete physical
chain through v186. Its own serial repeats golden and ordinary child
promotion, then joins the C797 attempt, reply and retained terminal to
the same child client, VAS, channel and object `0xbeff003d`. The pinned
driver checks an exact 32-byte RM ALLOC reply with zero status and
parameters. The checker validates the serial acknowledgment of that
check. It verifies the terminal's route, CHID and reported 250 ms quiet
period, with `backing=retained submission=none`. CHRAM samples are raw
observations. C7C0, USERD, token and control publication records are
incompatible with this checkpoint. Hardware PDB installation,
scheduling, execution and retirement remain unverified.

Signed v191 is pinned to `0ff32888c` and requires the complete physical
compute chain through v189. Its own receipt repeats the token exchange
and empty, idle precondition before the control attempt. The attempt
must name the same child channel, GR0 runlist, CHID and PF candidate.
The publication marker must report the exact slot-zero 8-byte GPFIFO
entry `0x0000200000605000` for the 32-byte push. The terminal sample
requires GET=PUT=1, fence `0xc7c00001`, guard `0x513ba710`, enabled and
idle CHRAM, and the driver's 250 ms quiet observation. The retained
completion reports `shader_dispatches=0 submission=control_fenced`.

A stop during publication preserves uncertain submission. A later
fault, timeout or nested GuardClock park preserves the previously
reported publication. For a global fault or incomplete sequence, the
JSON flags observed serial markers separately from a verified control
sequence. Every such outcome stops the stage. Shader execution and
retirement remain unverified.

The parser flags missing or truncated records, wrong image or epoch, RM
status 31, GSP failures, VT-d faults and PD53 crash or quarantine.
It checks the available DMA-onset fault fields even when ancillary fields
are cut off. It keeps scheduling
and the installed RAMIN/PDB unverified. Signed v181 at `89c8f5e70` emits
`scheduled=0` for the path with zero explicit schedule RPCs. Signed v182
at `1bf6e4c77` emits `schedule_rpc=none`.
A positive hardware scheduling or PDB assertion on a fresh diagnostic record is
a stop. A coherent sequence does not qualify a new GPU epoch, channel
execution, or DMA retirement. PD53 crash, hung, stack overflow,
quarantine, hotswap success, and restart records stop the check through
EOF. A denied hotswap request such as `[service.hotswap.err] pd=53
reason=gpu_reset_unverified` can appear in the capture. Service latency
and memory telemetry can also appear. Conflicting GPU diagnostic
records, including same-channel, sysmem and VRAM copy receipts, stop
the check. The read-only VRAM preflight
inventory can appear in the fresh-GR images. Monitored receipt and failure
tags must have a payload after the source's single ASCII space. The checker
ignores unrelated serial tags.

The pinned image digest checks the supplied file. It does not attest
which image the target actually booted or cryptographically link a raw
log to that file. Use the signed release verifier and the independent
boot/load custody record for that linkage. The 132-page checks rely on
the driver's verification receipts. The serial carries root slices and
the control bodies, with no full table-page dump. A stopped or
truncated capture cannot fill in unobserved records.

The test suite includes synthetic complete and negative cases, a
byte-for-byte comparison with the archived R535 v6 control frame, and
the archived v159 status-31 and GR0 route records, and an archived VT-d
fault. The twelve staged QEMU fallback logs have no native GA104 receipt
and stop as incomplete. Complete native receipts remain pending.
