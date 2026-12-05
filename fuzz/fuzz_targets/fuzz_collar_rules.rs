// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_collar::{is_valid_target, parse_rules, permitted, DiaryRecord, Effect, Right};

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }

    // 1. Exercise wire-code and string right parsing on arbitrary bytes.
    let _ = Right::from_u8(data[0]);
    if let Ok(text) = core::str::from_utf8(data) {
        let _ = text.parse::<Right>();
        let valid_t = is_valid_target(text);
        if valid_t {
            assert!(!text.is_empty());
            assert!(!text.contains('*'));
            assert!(text.is_ascii());
        }

        // 2. Atomic Collar rules file parser + grant evaluation invariants.
        if let Ok(rules) = parse_rules(text) {
            for rule in &rules {
                assert!(is_valid_target(&rule.grant.target));
                assert_ne!(rule.grant.run, 0);
                assert_ne!(rule.grant.expires_at, 0);

                // At this grant's expiry it no longer counts: the answer must be a
                // denial unless another matching permit is still unexpired.
                let at = rule.grant.expires_at;
                let at_expiry = permitted(
                    &rules,
                    rule.grant.right,
                    &rule.grant.target,
                    rule.grant.run,
                    at,
                );
                let other_permit_active = rules.iter().any(|r| {
                    r.effect == Effect::Permit
                        && r.grant.matches(rule.grant.right, &rule.grant.target, rule.grant.run, at)
                });
                if !other_permit_active {
                    assert!(!at_expiry, "expired Collar rule must never permit");
                }
                assert!(!rule.grant.matches(rule.grant.right, &rule.grant.target, rule.grant.run, at));

                // Check before-expiry: if any matching active rule is Deny, result must be false.
                let now = rule.grant.expires_at.saturating_sub(1);
                let res = permitted(
                    &rules,
                    rule.grant.right,
                    &rule.grant.target,
                    rule.grant.run,
                    now,
                );
                let has_deny = rules.iter().any(|r| {
                    r.effect == Effect::Deny
                        && r.grant.matches(rule.grant.right, &rule.grant.target, rule.grant.run, now)
                });
                if has_deny {
                    assert!(!res, "Collar deny rule must override permit");
                }
            }

            // Probe arbitrary query parameters derived from input bytes.
            let right = Right::ALL[(data[0] as usize) % Right::ALL.len()];
            let run = u64::from(data.get(1).copied().unwrap_or(1));
            let now = u64::from(data.get(2).copied().unwrap_or(0));
            let _ = permitted(&rules, right, "/apps/example", run, now);
        }

        // 3. Versioned Collar diary line decoder + round-trip line-injection safety.
        for line in text.lines() {
            if let Ok(rec) = DiaryRecord::decode(line) {
                let encoded = rec.encode();
                assert_eq!(
                    encoded.lines().count(),
                    1,
                    "encoded diary record must not span multiple lines"
                );
                assert_eq!(DiaryRecord::decode(&encoded), Ok(rec));
            }
        }
    }
});
