mod cli;
mod config;
mod overlay;
mod plugin;

use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTimeParts {
    pub year: i32,
    pub month: i32,
    pub day: i32,
    pub hour: i32,
    pub minute: i32,
    pub second: i32,
}

pub fn format_timestamp(parts: LocalTimeParts) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        parts.year, parts.month, parts.day, parts.hour, parts.minute, parts.second
    )
}

fn local_time_parts(epoch_secs: i64) -> LocalTimeParts {
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        let time = epoch_secs as libc::time_t;
        libc::localtime_r(&time, &mut tm);
        LocalTimeParts {
            year: tm.tm_year + 1900,
            month: tm.tm_mon + 1,
            day: tm.tm_mday,
            hour: tm.tm_hour,
            minute: tm.tm_min,
            second: tm.tm_sec,
        }
    }
}

pub fn format_epoch_local(epoch_secs: i64) -> String {
    format_timestamp(local_time_parts(epoch_secs))
}

pub fn now_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    format_epoch_local(secs)
}

fn main() {
    let code = cli::run(
        std::env::args().skip(1).collect(),
        &config::Env::from_process(),
    );
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn now_timestamp_has_expected_shape() {
        assert_eq!(
            format_timestamp(LocalTimeParts {
                year: 2026,
                month: 1,
                day: 2,
                hour: 3,
                minute: 4,
                second: 5,
            }),
            "2026-01-02 03:04:05"
        );
        let now = now_timestamp();
        assert_eq!(now.len(), 19, "{now:?}");
        let bytes = now.as_bytes();
        for (index, byte) in bytes.iter().enumerate() {
            match index {
                4 | 7 => assert_eq!(*byte, b'-', "{now:?}"),
                10 => assert_eq!(*byte, b' ', "{now:?}"),
                13 | 16 => assert_eq!(*byte, b':', "{now:?}"),
                _ => assert!(byte.is_ascii_digit(), "{now:?}"),
            }
        }
        let epoch = format_epoch_local(0);
        assert_eq!(epoch.len(), 19, "{epoch:?}");
        assert_eq!(epoch.as_bytes()[4], b'-');
        assert_eq!(epoch.as_bytes()[10], b' ');
    }
}
