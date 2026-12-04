# x17 R535 startup first-owner notifier/FE join — v4

The correct fresh-state comparison for SexOS v224 is the Linux **startup** C67D owner push, PUT 42→96 dwords, followed by the C67D 96→110 update. Both are in the original v4 `startup/hdmi.bin` under Ventoy `x17-nouveau-535/captures/hdmi-b3f0ca5c-ea1e-4cbf-9645-937a4f39c162/`; the unmodified local copy and manifest were previously verified. Startup snapshot SHA-256 `8f4cbd29682a79cc63fae588663e9962f804574c27c115754c1334130e78c2f7`, 8,355 records, zero dropped and zero truncated. This read-only extraction does not touch the raw EDID or RPC snapshots.

Use [export_startup_owner_join.py](analysis/export_startup_owner_join.py), SHA-256 `0463b2e83a57b03b16fb61a1efec7f7426af1529ce4d1ea0df535380ecea02e4`:

```sh
python3 docs/handoff/data/x17_r535_ventoy_hdmi/analysis/export_startup_owner_join.py \
  /path/to/hdmi-b3f0ca5c-ea1e-4cbf-9645-937a4f39c162 \
  > docs/handoff/data/x17_r535_ventoy_hdmi/analysis/v4_startup_owner_join.json
sha256sum docs/handoff/data/x17_r535_ventoy_hdmi/analysis/v4_startup_owner_join.json
```

The [compact machine-readable join](analysis/v4_startup_owner_join.json) is 13,240 bytes, SHA-256 `87e4b086b7536c5f2d2b898a619dcbc24bb092143492a41de7a022230dbf882d`. Re-extraction compared byte-for-byte. The script requires exactly one C67D push at each PUT range, paired notifier initialization, ordered wait start/end, one publication FE sample, contiguous FE sample indices equal to the notifier wait count, and zero recorder loss. Each raw record includes zero-based source offsets, timestamp, a/b/c/d, payload dwords and hash; each FE poll run includes exact first/last sample indices, offsets and times.

| Startup join | First owner 42→96 | Follow-on core 96→110 |
| --- | --- | --- |
| C67D record; payload bytes | offset 8812; `[8860,9076)` | offset 292880; `[292928,292984)` |
| Push payload SHA-256 | `580d7e69220bc1ab99ea3a26f37954625663463d37a74e2362ab8e04f301e496` | `cdcc743cef33b44255cca157f3b560ad4c41c839e61af82b6685a17f7aeba99b` |
| Core notifier at offset 0 before init | `[0,0,0,0]` | `[0x80000000,0,0xae79c760,6]` |
| After init / at wait start | `[0,0,0,0]` / `[0,0,0,0]` | `[0,0,0,0]` / `[0,0,0,0]` |
| FE at PUT publication | `0x200b0000 → 0x200c0000`, exception `0x816`, error 0 | `0x200b0000 → 0x200c0000`, exception `0x8a2`, error 0 |
| FE wait samples | 5,901; bit 27 sampled set in 2,709 | 2,311; bit 27 sampled set in 2,210 |
| Notifier after wait | `[0x80000000,0,0xae79c760,6]`; no timeout | `[0x80000000,0,0xaf7816c0,6]`; no timeout |
| Push to notifier completion | 37.819 ms | 14.816 ms |

The first wait's exact FE status runs are `0x200c0000` at samples 0–2 (3), `0xa20c0007` at 3–3190 (3,188), `0xaa0c0007` at 3191–5899 (2,709), then `0x200b0000` at 5900 (1). The second runs are `0xa20c0005` at 0–33 (34), `0xa20c0007` at 34–99 (66), `0xaa0c0007` at 100–2309 (2,210), then `0x200b0000` at 2310 (1). Bit 27 is a sampled observation, not proof of every unsampled transition or its cause. Both wait-end records have `time < 0` false; the source's wait loop tests notifier `FINISHED` before returning. A preceding C67E window push at startup record offset 292504 is captured in the JSON before the 96→110 core update.

The full [v4 method map](analysis/v4_display_map.json) retains exact ordered raw dwords and method/data pairs. In the first-owner 42→96 C67D push, head subchannel-1 `0x0018=0x10` and `0x0000=0` occur before `0x0004`; this differs from the current SexOS v224 packet as reported in [PR #1024](https://github.com/xirtus/sexos/pull/1024). The later user first-modeset starts from an already configured display and should not replace this fresh-state comparator. The startup trace provides a working host sequence and observed notifier progress; GSP-internal decisions, the full saved RM SOR map, FE changes between poll iterations, and electrical scanout state remain **UNOBSERVED**.
