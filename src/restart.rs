use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

const SOCKET: &str = "ZESTWM_SOCKET";
const PATIENCE: Duration = Duration::from_secs(1);
const REPLACED: &str = " (deleted)";

fn quoted(text: &str) -> String {
    let mut quoted = String::from("\"");
    for letter in text.chars() {
        match letter {
            '"' | '\\' => quoted.extend(['\\', letter]),
            letter if letter.is_control() => {
                quoted.push_str(&format!("\\u{:04x}", u32::from(letter)));
            }
            letter => quoted.push(letter),
        }
    }
    quoted.push('"');
    quoted
}

fn request(program: &str, session: &str) -> String {
    let id = std::process::id().to_string();
    let words = ["restart", "with", &id, program, "--attach", session];
    format!("[{}]\n", words.map(quoted).join(","))
}

fn tell(socket: &Path, session: &str) -> std::io::Result<()> {
    let own = std::env::current_exe()?;
    let own = own.to_string_lossy();
    let program = own.strip_suffix(REPLACED).unwrap_or(&own);
    let mut stream = UnixStream::connect(socket)?;
    stream.set_write_timeout(Some(PATIENCE))?;
    stream.write_all(request(program, session).as_bytes())
}

pub fn offer(session: &str) {
    if let Some(socket) = std::env::var_os(SOCKET).filter(|socket| !socket.is_empty()) {
        let _ = tell(Path::new(&socket), session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixListener;

    #[test]
    fn zestwm_is_told_how_to_open_the_session_again() {
        let name = format!("zestterm-restart-{}", std::process::id());
        let socket = std::env::temp_dir().join(name);
        let listener = UnixListener::bind(&socket).unwrap();
        tell(&socket, "work").unwrap();
        std::fs::remove_file(&socket).unwrap();
        let mut line = String::new();
        let (stream, _) = listener.accept().unwrap();
        BufReader::new(stream).read_line(&mut line).unwrap();
        let own = std::env::current_exe().unwrap();
        let id = std::process::id();
        let wanted = format!(
            "[\"restart\",\"with\",\"{id}\",\"{}\",\"--attach\",\"work\"]\n",
            own.display()
        );
        assert_eq!(line, wanted);
        assert!(tell(&socket, "work").is_err());
    }

    #[test]
    fn odd_paths_are_quoted() {
        assert_eq!(quoted("/a \"b\"\\c\n"), "\"/a \\\"b\\\"\\\\c\\u000a\"");
    }
}
