// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! NVMe SMART / Health Information Log Page (`LID 0x02`, 512 bytes) parser and
//! thermal/wear health classifier (`no_std`, zero-heap).
//!
//! Decodes the NVM Express Base Specification SMART / Health log page into a
//! structured `SmartHealth` record and classifies drive health into
//! `HealthStatus::{Healthy, ThermalWarning, WearWarning, Critical}`.
//!
//! Designed to compile both inside `apps/sexdrive` on `x86_64-sex.json` and
//! standalone under `rustc --edition=2021 --test` on the host.

/// NVMe Get Log Page identifier for SMART / Health Information.
pub const SMART_LOG_PAGE_ID: u8 = 0x02;

/// Fixed byte length of the NVMe SMART / Health Information log page.
pub const SMART_LOG_PAGE_BYTES: usize = 512;

/// Kelvin-to-Celsius offset (`0 °C == 273 K` per NVMe integer Kelvin encoding).
pub const KELVIN_ZERO_C: i32 = 273;

/// Composite temperature warning threshold (°C).
pub const THERMAL_WARNING_C: i32 = 70;

/// Composite temperature critical threshold (°C).
pub const THERMAL_CRITICAL_C: i32 = 80;

/// Percentage-used wear warning threshold (%).
pub const WEAR_WARNING_PCT: u8 = 80;

/// Percentage-used wear critical threshold (%).
pub const WEAR_CRITICAL_PCT: u8 = 100;

/// Critical warning bitmask: available spare has fallen below threshold.
pub const CRIT_SPARE_BELOW_THRESHOLD: u8 = 1 << 0;
/// Critical warning bitmask: temperature exceeded over-temp or under-temp limit.
pub const CRIT_TEMPERATURE: u8 = 1 << 1;
/// Critical warning bitmask: NVM subsystem reliability degraded.
pub const CRIT_RELIABILITY_DEGRADED: u8 = 1 << 2;
/// Critical warning bitmask: media has been placed in read-only mode.
pub const CRIT_MEDIA_READ_ONLY: u8 = 1 << 3;
/// Critical warning bitmask: volatile memory backup device has failed.
pub const CRIT_VOLATILE_BACKUP_FAILED: u8 = 1 << 4;
/// Critical warning bitmask: persistent memory region read-only or unreliable.
pub const CRIT_PMR_READ_ONLY: u8 = 1 << 5;

/// Number of optional per-controller temperature sensors in the log page.
pub const TEMP_SENSOR_COUNT: usize = 8;

/// Overall health classification derived from an NVMe SMART log page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthStatus {
    /// All thermal, spare, wear, media-error, and critical-warning checks pass.
    Healthy,
    /// Composite temperature is at or above 70 °C (and below 80 °C).
    ThermalWarning,
    /// Wear level is at or above 80 % (and below 100 %) or available spare has
    /// reached its threshold without dropping below it.
    WearWarning,
    /// Critical condition: NVMe critical-warning bit set, composite temperature
    /// >= 80 °C, available spare below threshold, wear >= 100 %, or media errors > 0.
    Critical,
}

impl HealthStatus {
    /// Stable lowercase tag suitable for serial logs and telemetry.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::ThermalWarning => "thermal_warning",
            Self::WearWarning => "wear_warning",
            Self::Critical => "critical",
        }
    }

    /// Returns `true` for any non-healthy state.
    pub const fn needs_attention(self) -> bool {
        !matches!(self, Self::Healthy)
    }
}

/// Decoded NVMe SMART / Health Information log page (`LID 0x02`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SmartHealth {
    /// Raw NVMe Critical Warning bitmask (byte 0).
    pub critical_warning: u8,
    /// Raw composite temperature in Kelvin (bytes 1..=2, LE).
    pub composite_temp_kelvin: u16,
    /// Composite temperature converted to degrees Celsius (`kelvin - 273`).
    pub composite_temp_celsius: i32,
    /// Normalized remaining spare capacity percentage (byte 3, 0..=100).
    pub available_spare: u8,
    /// Normalized spare capacity threshold percentage (byte 4, 0..=100).
    pub available_spare_threshold: u8,
    /// Vendor estimate of NVM subsystem life used in percent (byte 5, 0..=255).
    pub percentage_used: u8,
    /// Endurance Group Critical Warning Summary (byte 6).
    pub endurance_critical_warning: u8,
    /// Data units read in thousands of 512-byte units (bytes 32..=47, LE, saturated to u64).
    pub data_units_read: u64,
    /// Data units written in thousands of 512-byte units (bytes 48..=63, LE, saturated to u64).
    pub data_units_written: u64,
    /// Power-on hours (bytes 128..=143, LE, saturated to u64).
    pub power_on_hours: u64,
    /// Unsafe shutdown count (bytes 144..=159, LE, saturated to u64).
    pub unsafe_shutdowns: u64,
    /// Media and data integrity error count (bytes 160..=175, LE, saturated to u64).
    pub media_errors: u64,
    /// Number of Error Information Log entries (bytes 176..=191, LE, saturated to u64).
    pub error_log_entries: u64,
    /// Cumulative minutes spent at/above warning composite temp (bytes 192..=195, LE).
    pub warning_temp_time_mins: u32,
    /// Cumulative minutes spent at/above critical composite temp (bytes 196..=199, LE).
    pub critical_temp_time_mins: u32,
    /// Optional temperature sensors 1..=8 in Kelvin (bytes 200..=215, LE; 0 = unreported).
    pub temp_sensors_kelvin: [u16; TEMP_SENSOR_COUNT],
    /// Derived health classification.
    pub status: HealthStatus,
}

#[inline]
const fn read_u16_le(buf: &[u8; SMART_LOG_PAGE_BYTES], offset: usize) -> u16 {
    u16::from_le_bytes([buf[offset], buf[offset + 1]])
}

#[inline]
const fn read_u32_le(buf: &[u8; SMART_LOG_PAGE_BYTES], offset: usize) -> u32 {
    u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

#[inline]
const fn read_u128_sat_u64(buf: &[u8; SMART_LOG_PAGE_BYTES], offset: usize) -> u64 {
    let lo = u64::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
        buf[offset + 4],
        buf[offset + 5],
        buf[offset + 6],
        buf[offset + 7],
    ]);
    let hi = u64::from_le_bytes([
        buf[offset + 8],
        buf[offset + 9],
        buf[offset + 10],
        buf[offset + 11],
        buf[offset + 12],
        buf[offset + 13],
        buf[offset + 14],
        buf[offset + 15],
    ]);
    if hi != 0 {
        u64::MAX
    } else {
        lo
    }
}

/// Convert an NVMe Kelvin temperature reading to degrees Celsius.
#[inline]
pub const fn kelvin_to_celsius(kelvin: u16) -> i32 {
    (kelvin as i32) - KELVIN_ZERO_C
}

impl SmartHealth {
    /// Parse a 512-byte NVMe SMART / Health Information log page (`LID 0x02`)
    /// and classify the drive's health.
    pub const fn parse_log_page(page: &[u8; SMART_LOG_PAGE_BYTES]) -> Self {
        let critical_warning = page[0];
        let composite_temp_kelvin = read_u16_le(page, 1);
        let composite_temp_celsius = kelvin_to_celsius(composite_temp_kelvin);
        let available_spare = page[3];
        let available_spare_threshold = page[4];
        let percentage_used = page[5];
        let endurance_critical_warning = page[6];

        let data_units_read = read_u128_sat_u64(page, 32);
        let data_units_written = read_u128_sat_u64(page, 48);
        let power_on_hours = read_u128_sat_u64(page, 128);
        let unsafe_shutdowns = read_u128_sat_u64(page, 144);
        let media_errors = read_u128_sat_u64(page, 160);
        let error_log_entries = read_u128_sat_u64(page, 176);

        let warning_temp_time_mins = read_u32_le(page, 192);
        let critical_temp_time_mins = read_u32_le(page, 196);

        let temp_sensors_kelvin = [
            read_u16_le(page, 200),
            read_u16_le(page, 202),
            read_u16_le(page, 204),
            read_u16_le(page, 206),
            read_u16_le(page, 208),
            read_u16_le(page, 210),
            read_u16_le(page, 212),
            read_u16_le(page, 214),
        ];

        let status = classify_health(
            critical_warning,
            composite_temp_kelvin,
            composite_temp_celsius,
            available_spare,
            available_spare_threshold,
            percentage_used,
            media_errors,
        );

        Self {
            critical_warning,
            composite_temp_kelvin,
            composite_temp_celsius,
            available_spare,
            available_spare_threshold,
            percentage_used,
            endurance_critical_warning,
            data_units_read,
            data_units_written,
            power_on_hours,
            unsafe_shutdowns,
            media_errors,
            error_log_entries,
            warning_temp_time_mins,
            critical_temp_time_mins,
            temp_sensors_kelvin,
            status,
        }
    }

    /// Convenience wrapper that accepts a raw byte slice of at least 512 bytes.
    pub fn parse_slice(bytes: &[u8]) -> Option<Self> {
        let page: &[u8; SMART_LOG_PAGE_BYTES] = bytes.get(..SMART_LOG_PAGE_BYTES)?.try_into().ok()?;
        Some(Self::parse_log_page(page))
    }

    /// Returns the classified `HealthStatus`.
    #[inline]
    pub const fn status(&self) -> HealthStatus {
        self.status
    }

    /// Returns `true` if any NVMe critical-warning bit is asserted.
    #[inline]
    pub const fn has_critical_warning(&self) -> bool {
        self.critical_warning != 0
    }

    /// Returns `true` if available spare has dropped strictly below the
    /// controller's spare threshold (when a non-zero threshold is reported).
    #[inline]
    pub const fn spare_below_threshold(&self) -> bool {
        self.available_spare_threshold > 0 && self.available_spare < self.available_spare_threshold
    }

    /// Returns `true` if the drive has been placed in read-only mode.
    #[inline]
    pub const fn is_read_only(&self) -> bool {
        (self.critical_warning & CRIT_MEDIA_READ_ONLY) != 0
    }

    /// Returns temperature sensor `index` (`0..8`, corresponding to NVMe
    /// Temperature Sensor 1..8) in degrees Celsius, or `None` if out of range
    /// or unreported (`0 K`).
    #[inline]
    pub const fn sensor_temp_celsius(&self, index: usize) -> Option<i32> {
        if index >= TEMP_SENSOR_COUNT {
            return None;
        }
        let k = self.temp_sensors_kelvin[index];
        if k == 0 {
            None
        } else {
            Some(kelvin_to_celsius(k))
        }
    }
}

const fn classify_health(
    critical_warning: u8,
    composite_temp_kelvin: u16,
    composite_temp_celsius: i32,
    available_spare: u8,
    available_spare_threshold: u8,
    percentage_used: u8,
    media_errors: u64,
) -> HealthStatus {
    let spare_below = available_spare_threshold > 0 && available_spare < available_spare_threshold;
    let temp_reported = composite_temp_kelvin > 0;

    // 1. Critical conditions always dominate.
    if critical_warning != 0
        || (temp_reported && composite_temp_celsius >= THERMAL_CRITICAL_C)
        || media_errors > 0
        || spare_below
        || percentage_used >= WEAR_CRITICAL_PCT
    {
        return HealthStatus::Critical;
    }

    // 2. Thermal warning (>= 70 °C and < 80 °C).
    if temp_reported && composite_temp_celsius >= THERMAL_WARNING_C {
        return HealthStatus::ThermalWarning;
    }

    // 3. Wear warning (>= 80 % life used, or spare right at threshold).
    let spare_at_threshold =
        available_spare_threshold > 0 && available_spare == available_spare_threshold;
    if percentage_used >= WEAR_WARNING_PCT || spare_at_threshold {
        return HealthStatus::WearWarning;
    }

    HealthStatus::Healthy
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_u16_le(page: &mut [u8; 512], offset: usize, val: u16) {
        page[offset..offset + 2].copy_from_slice(&val.to_le_bytes());
    }

    fn put_u32_le(page: &mut [u8; 512], offset: usize, val: u32) {
        page[offset..offset + 4].copy_from_slice(&val.to_le_bytes());
    }

    fn put_u128_le(page: &mut [u8; 512], offset: usize, val: u128) {
        page[offset..offset + 16].copy_from_slice(&val.to_le_bytes());
    }

    fn healthy_page() -> [u8; 512] {
        let mut page = [0u8; 512];
        page[0] = 0; // critical_warning = 0
        put_u16_le(&mut page, 1, 315); // 42 °C
        page[3] = 100; // available_spare = 100%
        page[4] = 10; // available_spare_threshold = 10%
        page[5] = 12; // percentage_used = 12%
        put_u128_le(&mut page, 32, 123_456); // data_units_read
        put_u128_le(&mut page, 48, 65_432); // data_units_written
        put_u128_le(&mut page, 128, 1_234); // power_on_hours
        put_u128_le(&mut page, 144, 7); // unsafe_shutdowns
        put_u128_le(&mut page, 160, 0); // media_errors
        put_u128_le(&mut page, 176, 2); // error_log_entries
        put_u32_le(&mut page, 192, 0); // warning_temp_time_mins
        put_u32_le(&mut page, 196, 0); // critical_temp_time_mins
        put_u16_le(&mut page, 200, 313); // sensor 1 = 40 °C
        put_u16_le(&mut page, 202, 318); // sensor 2 = 45 °C
        page
    }

    #[test]
    fn parses_healthy_smart_log_page_fields() {
        let page = healthy_page();
        let h = SmartHealth::parse_log_page(&page);

        assert_eq!(h.status(), HealthStatus::Healthy);
        assert_eq!(h.status().as_str(), "healthy");
        assert!(!h.status().needs_attention());
        assert_eq!(h.critical_warning, 0);
        assert!(!h.has_critical_warning());
        assert!(!h.spare_below_threshold());
        assert!(!h.is_read_only());
        assert_eq!(h.composite_temp_kelvin, 315);
        assert_eq!(h.composite_temp_celsius, 42);
        assert_eq!(h.available_spare, 100);
        assert_eq!(h.available_spare_threshold, 10);
        assert_eq!(h.percentage_used, 12);
        assert_eq!(h.data_units_read, 123_456);
        assert_eq!(h.data_units_written, 65_432);
        assert_eq!(h.power_on_hours, 1_234);
        assert_eq!(h.unsafe_shutdowns, 7);
        assert_eq!(h.media_errors, 0);
        assert_eq!(h.error_log_entries, 2);
        assert_eq!(h.sensor_temp_celsius(0), Some(40));
        assert_eq!(h.sensor_temp_celsius(1), Some(45));
        assert_eq!(h.sensor_temp_celsius(2), None);
        assert_eq!(h.sensor_temp_celsius(99), None);
    }

    #[test]
    fn classifies_thermal_warning_and_critical_boundaries() {
        let mut page = healthy_page();

        // 69 °C (342 K) -> Healthy
        put_u16_le(&mut page, 1, 342);
        assert_eq!(SmartHealth::parse_log_page(&page).status(), HealthStatus::Healthy);

        // 70 °C (343 K) -> ThermalWarning
        put_u16_le(&mut page, 1, 343);
        let warn = SmartHealth::parse_log_page(&page);
        assert_eq!(warn.composite_temp_celsius, 70);
        assert_eq!(warn.status(), HealthStatus::ThermalWarning);
        assert_eq!(warn.status().as_str(), "thermal_warning");
        assert!(warn.status().needs_attention());

        // 79 °C (352 K) -> still ThermalWarning
        put_u16_le(&mut page, 1, 352);
        assert_eq!(
            SmartHealth::parse_log_page(&page).status(),
            HealthStatus::ThermalWarning
        );

        // 80 °C (353 K) -> Critical
        put_u16_le(&mut page, 1, 353);
        let crit = SmartHealth::parse_log_page(&page);
        assert_eq!(crit.composite_temp_celsius, 80);
        assert_eq!(crit.status(), HealthStatus::Critical);
        assert_eq!(crit.status().as_str(), "critical");
    }

    #[test]
    fn classifies_wear_warning_and_critical_wear() {
        let mut page = healthy_page();

        // 79 % used -> Healthy
        page[5] = 79;
        assert_eq!(SmartHealth::parse_log_page(&page).status(), HealthStatus::Healthy);

        // 80 % used -> WearWarning
        page[5] = 80;
        assert_eq!(
            SmartHealth::parse_log_page(&page).status(),
            HealthStatus::WearWarning
        );

        // 99 % used -> WearWarning
        page[5] = 99;
        assert_eq!(
            SmartHealth::parse_log_page(&page).status(),
            HealthStatus::WearWarning
        );

        // 100 % used -> Critical
        page[5] = 100;
        assert_eq!(
            SmartHealth::parse_log_page(&page).status(),
            HealthStatus::Critical
        );
    }

    #[test]
    fn classifies_available_spare_threshold_and_media_errors() {
        let mut page = healthy_page();

        // Spare right at threshold (10% == 10%) -> WearWarning
        page[3] = 10;
        page[4] = 10;
        let at_thresh = SmartHealth::parse_log_page(&page);
        assert!(!at_thresh.spare_below_threshold());
        assert_eq!(at_thresh.status(), HealthStatus::WearWarning);

        // Spare strictly below threshold (9% < 10%) -> Critical
        page[3] = 9;
        let below = SmartHealth::parse_log_page(&page);
        assert!(below.spare_below_threshold());
        assert_eq!(below.status(), HealthStatus::Critical);

        // Reset spare to healthy, inject 1 media error -> Critical
        let mut media_page = healthy_page();
        put_u128_le(&mut media_page, 160, 1);
        let m = SmartHealth::parse_log_page(&media_page);
        assert_eq!(m.media_errors, 1);
        assert_eq!(m.status(), HealthStatus::Critical);
    }

    #[test]
    fn critical_warning_bitmask_triggers_critical_even_when_metrics_look_normal() {
        for bit in [
            CRIT_SPARE_BELOW_THRESHOLD,
            CRIT_TEMPERATURE,
            CRIT_RELIABILITY_DEGRADED,
            CRIT_MEDIA_READ_ONLY,
            CRIT_VOLATILE_BACKUP_FAILED,
            CRIT_PMR_READ_ONLY,
        ] {
            let mut page = healthy_page();
            page[0] = bit;
            let h = SmartHealth::parse_log_page(&page);
            assert!(h.has_critical_warning());
            assert_eq!(h.status(), HealthStatus::Critical);
            assert_eq!(h.is_read_only(), bit == CRIT_MEDIA_READ_ONLY);
        }
    }

    #[test]
    fn saturates_128bit_counters_and_handles_short_slices() {
        let mut page = healthy_page();
        put_u128_le(&mut page, 128, (1u128 << 80) + 42); // power_on_hours > u64::MAX
        put_u128_le(&mut page, 144, u128::MAX); // unsafe_shutdowns > u64::MAX
        let h = SmartHealth::parse_log_page(&page);
        assert_eq!(h.power_on_hours, u64::MAX);
        assert_eq!(h.unsafe_shutdowns, u64::MAX);
        assert_eq!(h.status(), HealthStatus::Healthy);

        assert!(SmartHealth::parse_slice(&page[..511]).is_none());
        assert_eq!(SmartHealth::parse_slice(&page), Some(h));
    }

    #[test]
    fn zeroed_unreported_log_page_does_not_false_alarm() {
        let zero = [0u8; 512];
        let h = SmartHealth::parse_log_page(&zero);
        assert_eq!(h.composite_temp_kelvin, 0);
        assert_eq!(h.composite_temp_celsius, -273);
        assert_eq!(h.status(), HealthStatus::Healthy);
    }
}
