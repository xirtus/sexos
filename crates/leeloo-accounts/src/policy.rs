// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! What a sign-in still needs, step by step. The lock screen asks [`SignIn`] what to show
//! and tells it what happened; Files does the actual password hashing.

use leeloo_wink::webauthn;

use crate::{recovery, totp, Account};

/// Why the screen is asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Occasion {
    /// First sign-in after the computer starts (or switching to this account): the whole
    /// policy, 2-step included.
    Start,
    /// Waking a locked screen while still signed in: the password or the phone is enough,
    /// as on a Mac.
    Unlock,
}

/// What the screen shows next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Password field; `phone` says whether "Sign in with your phone" is offered too.
    First { phone: bool, password: bool },
    /// The 6-digit code field (with "Use a recovery code" beneath).
    Code,
    /// In.
    Done,
}

/// Seconds to wait before the next try after `failures` wrong answers in a row: free tries
/// first, then a growing pause that tops out at 15 minutes. Never a permanent lockout.
pub fn wait_after(failures: u32) -> u64 {
    match failures {
        0..=4 => 0,
        5 => 30,
        6 => 60,
        7 => 300,
        _ => 900,
    }
}

pub struct SignIn {
    occasion: Occasion,
    step: Step,
    failures: u32,
    not_before: u64,
}

impl SignIn {
    pub fn new(account: &Account, occasion: Occasion) -> SignIn {
        let password = account.password.is_some();
        let phone = !account.devices.is_empty();
        // No password and no phone: the account is open, as the lock screen is today
        // without a password.
        let step = if password || phone { Step::First { phone, password } } else { Step::Done };
        SignIn { occasion, step, failures: 0, not_before: 0 }
    }

    pub fn step(&self) -> Step { self.step }

    /// Seconds until another try is allowed (0 = now).
    pub fn wait(&self, now: u64) -> u64 { self.not_before.saturating_sub(now) }

    fn fail(&mut self, now: u64) -> Step {
        self.failures += 1;
        self.not_before = now + wait_after(self.failures);
        self.step
    }

    fn passed_first(&mut self, account: &Account) -> Step {
        self.failures = 0;
        self.step = if self.occasion == Occasion::Start && account.totp.is_some() { Step::Code } else { Step::Done };
        self.step
    }

    /// Files said whether the password was right.
    pub fn password(&mut self, account: &Account, right: bool, now: u64) -> Step {
        if self.wait(now) > 0 || !matches!(self.step, Step::First { password: true, .. }) { return self.step }
        if right { self.passed_first(account) } else { self.fail(now) }
    }

    /// The 6-digit code from the authenticator app.
    pub fn code(&mut self, account: &mut Account, typed: &str, now: u64) -> Step {
        if self.wait(now) > 0 || self.step != Step::Code { return self.step }
        let Some((secret, last)) = account.totp.as_mut() else { return self.step };
        match totp::verify(secret, typed, now, *last) {
            Some(step) => { *last = step; self.failures = 0; self.step = Step::Done; self.step }
            None => self.fail(now),
        }
    }

    /// A recovery code in place of the 6-digit code; it is used up.
    pub fn recovery_code(&mut self, account: &mut Account, typed: &str, now: u64) -> Step {
        if self.wait(now) > 0 || self.step != Step::Code { return self.step }
        if recovery::redeem(&mut account.recovery, typed) { self.failures = 0; self.step = Step::Done; self.step } else { self.fail(now) }
    }

    /// A Wink assertion already checked by [`webauthn::verify_assertion`] against this
    /// account's passkeys: the phone (something you have) plus Face ID or a fingerprint on
    /// it (something you are) is two steps at once. Saves the new signature counter.
    pub fn phone(&mut self, account: &mut Account, device: usize, signed: &webauthn::SignIn) -> Step {
        if !matches!(self.step, Step::First { phone: true, .. }) { return self.step }
        let Some(d) = account.devices.get_mut(device) else { return self.step };
        d.passkey.sign_count = signed.sign_count;
        self.failures = 0;
        self.step = Step::Done;
        self.step
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{Device, Role};
    use leeloo_wink::webauthn::{Passkey, PublicKey};

    fn account() -> Account {
        let mut a = Account::new([1; 16], "andreas", "Andreas", Role::Keyholder, 0).unwrap();
        a.password = Some("argon2id$...".into());
        a
    }

    #[test]
    fn password_then_code_at_start_but_not_when_unlocking() {
        let mut a = account();
        a.totp = Some((b"12345678901234567890".to_vec(), 0));
        let mut s = SignIn::new(&a, Occasion::Start);
        assert_eq!(s.step(), Step::First { phone: false, password: true });
        assert_eq!(s.password(&a, true, 59), Step::Code);
        assert_eq!(s.code(&mut a, "000000", 59), Step::Code);
        assert_eq!(s.code(&mut a, "287082", 59), Step::Done);
        // The same code cannot be used again.
        let mut again = SignIn::new(&a, Occasion::Start);
        again.password(&a, true, 60);
        assert_eq!(again.code(&mut a, "287082", 60), Step::Code);

        let mut u = SignIn::new(&a, Occasion::Unlock);
        assert_eq!(u.password(&a, true, 100), Step::Done);
    }

    #[test]
    fn wrong_answers_slow_down_but_never_lock_out() {
        let a = account();
        let mut s = SignIn::new(&a, Occasion::Unlock);
        for i in 0..5 { s.password(&a, false, 1000 + i); }
        assert_eq!(s.wait(1004), 30);
        assert_eq!(s.password(&a, true, 1010), s.step(), "ignored while waiting");
        assert_ne!(s.step(), Step::Done);
        assert_eq!(s.password(&a, true, 1034), Step::Done);
        assert_eq!(wait_after(100), 900);
    }

    #[test]
    fn a_phone_signs_in_alone_and_a_recovery_code_replaces_the_code() {
        let mut a = account();
        a.totp = Some((b"k".to_vec(), 0));
        let (_, hashes) = crate::recovery::generate(&[[3; 8]; crate::recovery::COUNT]);
        a.recovery = hashes;
        a.devices.push(Device { passkey: Passkey { credential_id: alloc::vec![1], public_key: PublicKey::Ed25519([0; 32]), sign_count: 0, backed_up: true, prf: false }, name: "Phone".into(), added: 0 });
        let mut s = SignIn::new(&a, Occasion::Start);
        assert_eq!(s.step(), Step::First { phone: true, password: true });
        assert_eq!(s.phone(&mut a, 0, &webauthn::SignIn { sign_count: 9, prf: None }), Step::Done);
        assert_eq!(a.devices[0].passkey.sign_count, 9);

        let (codes, _) = crate::recovery::generate(&[[3; 8]; crate::recovery::COUNT]);
        let mut r = SignIn::new(&a, Occasion::Start);
        r.password(&a, true, 0);
        assert_eq!(r.recovery_code(&mut a, &codes[0], 0), Step::Done);
        assert_eq!(a.recovery.len(), crate::recovery::COUNT - 1);
    }

    #[test]
    fn an_account_without_password_or_phone_is_open() {
        let a = Account::new([2; 16], "guest", "Guest", Role::Guest, 0).unwrap();
        assert_eq!(SignIn::new(&a, Occasion::Start).step(), Step::Done);
    }
}
