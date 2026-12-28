use std::ffi::CString;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn since_epoch() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

fn write(pattern: &str, seconds: i64) -> String {
    let Ok(pattern) = CString::new(pattern) else {
        return String::new();
    };
    let mut buffer = [0u8; 256];
    let length = unsafe {
        let mut time: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&seconds, &mut time).is_null() {
            return String::new();
        }
        let start = buffer.as_mut_ptr().cast();
        libc::strftime(start, buffer.len(), pattern.as_ptr(), &time)
    };
    String::from_utf8_lossy(&buffer[..length]).into_owned()
}

pub fn now(pattern: &str) -> String {
    write(pattern, since_epoch().as_secs() as i64)
}

fn step(pattern: &str) -> u64 {
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            continue;
        }
        let kind = chars.find(|c| !matches!(c, '-' | '_' | '^' | '#' | 'E' | 'O' | '0'..='9'));
        if matches!(kind, Some('S' | 'T' | 'X' | 'c' | 'r' | 's' | '+')) {
            return 1;
        }
    }
    60
}

pub fn until_change(patterns: &[&str]) -> Duration {
    let step = patterns.iter().map(|p| step(p)).min().unwrap_or(60);
    let now = since_epoch();
    Duration::from_secs((now.as_secs() / step + 1) * step).saturating_sub(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_are_filled_in() {
        let text = write("%Y|%M:%S|%%é", 90 * 60 + 5);
        assert!(
            text.starts_with("1970|") || text.starts_with("1969|"),
            "{text}"
        );
        assert!(text.ends_with(":05|%é"), "{text}");
        assert_eq!(write("", 0), "");
        assert_eq!(write(&"%Y".repeat(200), 0), "");
        assert_eq!(write("a\0b", 0), "");
    }

    #[test]
    fn only_seconds_need_a_change_each_second() {
        assert_eq!(step("%H:%M"), 60);
        assert_eq!(step("%a %d %b, S"), 60);
        assert_eq!(step("%%S"), 60);
        assert_eq!(step("%H:%M:%S"), 1);
        assert_eq!(step("%-S"), 1);
        assert_eq!(step("%T"), 1);
        assert!(until_change(&["%H:%M"]) <= Duration::from_secs(60));
        assert!(until_change(&["%H:%M", "%T"]) <= Duration::from_secs(1));
    }
}
