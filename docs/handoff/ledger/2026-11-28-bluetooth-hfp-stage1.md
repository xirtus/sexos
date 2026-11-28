# 2026-11-28 Bluetooth headset mic, stage 1: RFCOMM + HFP Audio Gateway

- New `sex_bt::rfcomm` (TS 07.10 subset, credit-based flow control, checked FCS,
  bounded queues) and `sex_bt::hfp` (HFP 1.8 AG: SLC, codec negotiation CVSD/mSBC,
  gains, call buttons).
- `sex_bt::sdp`: find the headset's Hands-Free channel; our AG record on channel 13.
- Host tests: crates/sex-bt/tests/hfp_rfcomm.rs. Not wired into Cufflinks yet, and no
  audio yet (stage 2 = SCO over USB isochronous). Details: CUFFLINKS_BLUETOOTH §23.
