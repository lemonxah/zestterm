use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

const ZSHENV: &str = include_str!("shell/zshenv.zsh");
static WRITING: Mutex<()> = Mutex::new(());

fn write(folder: &Path) -> io::Result<()> {
    let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)?;
    let file = folder.join(".zshenv");
    if fs::read(&file).is_ok_and(|text| text == ZSHENV.as_bytes()) {
        return Ok(());
    }
    let new = folder.join(format!(".zshenv-{}", std::process::id()));
    fs::write(&new, ZSHENV)?;
    fs::rename(new, file)
}

pub fn zsh_folder() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_RUNTIME_DIR").filter(|value| !value.is_empty())?;
    let folder = PathBuf::from(base).join("zestterm/zsh");
    write(&folder).ok()?;
    Some(folder)
}
