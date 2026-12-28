use std::path::PathBuf;
use std::sync::OnceLock;

pub fn directory(pid: i32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

pub fn name(pid: i32) -> Option<String> {
    let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(name.trim().to_owned())
}

pub fn user() -> &'static str {
    static USER: OnceLock<String> = OnceLock::new();
    USER.get_or_init(|| std::env::var("USER").unwrap_or_default())
}

pub fn host() -> &'static str {
    static HOST: OnceLock<String> = OnceLock::new();
    HOST.get_or_init(|| {
        let mut name = [0u8; 256];
        let failed = unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len()) } != 0;
        let end = name.iter().position(|byte| *byte == 0).unwrap_or(0);
        if failed {
            return String::new();
        }
        String::from_utf8_lossy(&name[..end]).into_owned()
    })
}

fn foreground_group(stat: &str) -> Option<i32> {
    let (_, fields) = stat.rsplit_once(')')?;
    let group = fields.split_whitespace().nth(5)?.parse().ok()?;
    (group > 0).then_some(group)
}

pub fn foreground(shell: i32) -> Option<i32> {
    foreground_group(&std::fs::read_to_string(format!("/proc/{shell}/stat")).ok()?)
}

pub fn give_back_memory() {
    #[cfg(target_env = "gnu")]
    unsafe {
        libc::malloc_trim(0)
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_foreground_group_is_found_behind_odd_names() {
        let stat = "42 (a) b (c) S 1 42 42 34816 77 4194304 1 2";
        assert_eq!(foreground_group(stat), Some(77));
        assert_eq!(foreground_group("42 (sh) S 1 42 42 0 -1 0"), None);
    }
}
