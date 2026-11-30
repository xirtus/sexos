// SPDX-License-Identifier: GPL-3.0-only
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tether_proto::auth::{ct_eq_32, sha256};

pub const FAX_KEY_ENV: &str = "TETHER_FAX_LEASE_KEY";
const MAX_TTL_MS: u64 = 45_000;
const KEY_LEN: usize = 43;

pub struct FaxKey([u8; 32]);

impl FaxKey {
    pub fn parse(value: &str) -> Option<Self> {
        (value.len() == KEY_LEN
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
        .then(|| Self(sha256(value.as_bytes())))
    }
}

pub fn env_key() -> Result<Option<String>, String> {
    match std::env::var(FAX_KEY_ENV) {
        Ok(value) if FaxKey::parse(&value).is_some() => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        _ => Err(format!(
            "{FAX_KEY_ENV} must contain exactly 43 base64url characters"
        )),
    }
}

fn fax_caller(caller: &str) -> bool {
    caller.strip_prefix("fax-").is_some_and(|id| {
        id.len() == 20
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

pub struct Denied(pub &'static str, pub &'static str);

struct Reservation {
    owner: String,
    generation: u64,
    expires: Instant,
}

struct Active {
    owner: String,
    method: String,
    generation: u64,
}

#[derive(Default)]
struct State {
    reservation: Option<Reservation>,
    active: Option<Active>,
}

impl State {
    fn reserved(&self, generation: u64) -> Option<&str> {
        self.reservation
            .as_ref()
            .filter(|r| r.generation == generation && Instant::now() < r.expires)
            .map(|r| r.owner.as_str())
    }
}

pub struct Hardware {
    key: Option<FaxKey>,
    state: Mutex<State>,
    serial: Mutex<()>,
}

impl Hardware {
    pub fn new(key: Option<FaxKey>) -> Self {
        Self {
            key,
            state: Mutex::new(State::default()),
            serial: Mutex::new(()),
        }
    }

    pub fn guarded(&self) -> bool {
        self.key.is_some()
    }

    fn authenticate(&self, caller: &str, key: Option<&str>) -> Result<(), Denied> {
        let Some(expected) = &self.key else {
            return Err(Denied(
                "fax_guard_disabled",
                "The bridge has no Fax reservation key configured",
            ));
        };
        if !fax_caller(caller)
            || !key
                .and_then(FaxKey::parse)
                .is_some_and(|supplied| ct_eq_32(&expected.0, &supplied.0))
        {
            return Err(Denied(
                "fax_auth_required",
                "A guarded Fax caller and key are required",
            ));
        }
        Ok(())
    }

    pub fn reserve(
        &self,
        caller: &str,
        key: Option<&str>,
        ttl_ms: Option<u64>,
        generation: u64,
    ) -> Result<(), Denied> {
        self.authenticate(caller, key)?;
        let Some(ttl_ms) = ttl_ms.filter(|ms| (1..=MAX_TTL_MS).contains(ms)) else {
            return Err(Denied(
                "bad_args",
                "ttl_ms must be an integer from 1 to 45000",
            ));
        };
        let mut state = self.state.lock().unwrap();
        if state
            .reservation
            .as_ref()
            .is_some_and(|r| r.owner == caller && r.generation != generation)
        {
            return Err(Denied(
                "fax_session_changed",
                "The Fax reservation belongs to a replaced SexOS session",
            ));
        }
        if state
            .reserved(generation)
            .is_some_and(|owner| owner != caller)
            || state
                .active
                .as_ref()
                .is_some_and(|active| active.owner != caller || active.generation != generation)
        {
            return Err(Denied(
                "fax_reservation_busy",
                "Another caller owns the bridge reservation or an active mutation",
            ));
        }
        state.reservation = Some(Reservation {
            owner: caller.to_owned(),
            generation,
            expires: Instant::now() + Duration::from_millis(ttl_ms),
        });
        Ok(())
    }

    pub fn release(&self, caller: &str, key: Option<&str>, generation: u64) -> Result<(), Denied> {
        self.authenticate(caller, key)?;
        let mut state = self.state.lock().unwrap();
        if state.reserved(generation) != Some(caller) {
            return Err(Denied(
                "fax_reservation_required",
                "This caller has no current Fax reservation",
            ));
        }
        if state.active.is_some() {
            return Err(Denied("fax_reservation_busy", "A mutation is still active"));
        }
        state.reservation = None;
        Ok(())
    }

    pub fn begin(
        &self,
        caller: &str,
        method: &str,
        key: Option<&str>,
        generation: u64,
    ) -> Result<Mutation<'_>, Denied> {
        let serial = if self.guarded() {
            self.authenticate(caller, key)?;
            self.serial
                .try_lock()
                .map_err(|_| Denied("fax_reservation_busy", "A mutation is already active"))?
        } else {
            self.serial.lock().unwrap()
        };
        let mut state = self.state.lock().unwrap();
        if self.guarded() && state.reserved(generation) != Some(caller) {
            return Err(Denied(
                "fax_reservation_required",
                "This caller has no current Fax reservation",
            ));
        }
        state.active = Some(Active {
            owner: caller.to_owned(),
            method: method.to_owned(),
            generation,
        });
        Ok(Mutation {
            hardware: self,
            _serial: serial,
        })
    }

    pub fn status(&self, generation: u64) -> (String, String) {
        let state = self.state.lock().unwrap();
        let active = state
            .active
            .as_ref()
            .map(|active| format!("{}:{}", active.owner, active.method))
            .unwrap_or_default();
        (
            active,
            state.reserved(generation).unwrap_or_default().to_owned(),
        )
    }
}

pub struct Mutation<'a> {
    hardware: &'a Hardware,
    _serial: MutexGuard<'a, ()>,
}

impl Drop for Mutation<'_> {
    fn drop(&mut self) {
        self.hardware.state.lock().unwrap().active = None;
    }
}
