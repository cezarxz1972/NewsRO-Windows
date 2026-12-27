//! Windows power state via Win32 `GetSystemPowerStatus`: on battery, Battery Saver, charge.
//! Read on demand (before an optional auto-refresh tick or enrichment round), never polled.

use serde::Serialize;

#[derive(Debug, Clone, Copy, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PowerStatus {
    pub on_battery: bool,
    pub battery_saver: bool,
    /// 0–100, or None when unknown / no battery.
    pub percent: Option<u8>,
}

impl PowerStatus {
    /// Background network work is allowed only on AC or on battery without Battery Saver.
    pub fn allows_background(&self) -> bool {
        !self.battery_saver
    }

    /// Reading that goes on for hours (the headline archive, the name index) waits for the charger.
    pub fn allows_long_reading(&self) -> bool {
        !self.battery_saver && !self.on_battery
    }
}

#[cfg(windows)]
pub fn status() -> PowerStatus {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    if unsafe { GetSystemPowerStatus(&mut s) } == 0 {
        return PowerStatus::default();
    }
    PowerStatus {
        // ACLineStatus: 0 offline (battery), 1 online, 255 unknown.
        on_battery: s.ACLineStatus == 0,
        // SystemStatusFlag: 1 when Battery Saver is on.
        battery_saver: s.SystemStatusFlag == 1,
        percent: (s.BatteryLifePercent <= 100).then_some(s.BatteryLifePercent),
    }
}

#[cfg(not(windows))]
pub fn status() -> PowerStatus {
    PowerStatus::default()
}

/// Windows build number (22000+ is Windows 11) from `RtlGetVersion`, which, unlike
/// `GetVersionEx`, is not subject to manifest-based version lies.
#[cfg(windows)]
pub fn windows_build() -> u32 {
    use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
    use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;
    let mut info: OSVERSIONINFOW = unsafe { std::mem::zeroed() };
    info.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;
    if unsafe { RtlGetVersion(&mut info) } == 0 {
        info.dwBuildNumber
    } else {
        0
    }
}
