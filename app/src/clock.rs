//! The machine's clock and time zone: the two facts `gitten_core::time` is
//! handed rather than reading itself.

use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since the Unix epoch, now. Zero on a clock set before 1970,
/// which shows as an old date rather than a panic.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// POSIX `struct tm` as macOS and 64-bit Linux lay it out. Only
/// `tm_gmtoff` is read; the rest is here for its size and offsets.
#[repr(C)]
struct Tm {
    tm_sec: i32,
    tm_min: i32,
    tm_hour: i32,
    tm_mday: i32,
    tm_mon: i32,
    tm_year: i32,
    tm_wday: i32,
    tm_yday: i32,
    tm_isdst: i32,
    tm_gmtoff: i64,
    tm_zone: *const u8,
}

unsafe extern "C" {
    fn localtime_r(timep: *const i64, result: *mut Tm) -> *mut Tm;
}

/// How far east of UTC local time was at `unix`, in seconds: `3600` in
/// Paris in winter, `-18000` in New York. Per instant and not once, because
/// daylight saving moves it. Zero when the zone cannot be read, so a
/// timestamp still shows, in UTC.
///
/// The one place this workspace calls into libc. `std` has no time zones and
/// a crate for one offset is more than the job: `localtime_r` is POSIX, and
/// the struct above is its layout on every platform the window targets.
pub fn local_offset(unix: i64) -> i64 {
    // SAFETY: `tm` is a plain C struct; all-zero is a valid value of it, and
    // `localtime_r` only writes into the storage it is given.
    let mut tm: Tm = unsafe { std::mem::zeroed() };
    let ok = unsafe { !localtime_r(&unix, &mut tm).is_null() };
    if ok {
        tm.tm_gmtoff
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_offset_is_whole_minutes_within_a_day() {
        let off = local_offset(now());
        assert!(off.abs() <= 14 * 3600, "{off}");
        assert_eq!(off % 60, 0, "zones are whole minutes: {off}");
    }
}
