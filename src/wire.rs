use std::io::{self, Read, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use zestterm_vt::Colors;

use crate::pty::{GridSize, Launch};

pub const BUILD: &str = env!("ZESTTERM_BUILD");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    Attached,
    Detached,
    Lost,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    pub state: State,
    pub seconds: u64,
    pub programs: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub enum Request {
    Info,
    Attach,
    Open {
        id: u32,
        launch: Launch,
        size: GridSize,
        scrollback: usize,
        colors: Colors,
    },
    Input {
        id: u32,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    Resize {
        id: u32,
        size: GridSize,
    },
    Colors {
        id: u32,
        colors: Colors,
    },
    Scrollback {
        id: u32,
        limit: usize,
    },
    Close {
        id: u32,
    },
    Layout(#[serde(with = "serde_bytes")] Vec<u8>),
    Detach,
    End,
}

#[derive(Serialize, Deserialize)]
pub enum Event {
    Info(Info),
    Pane {
        id: u32,
        pid: i32,
        #[serde(with = "serde_bytes")]
        terminal: Vec<u8>,
    },
    Attached {
        name: Option<String>,
        #[serde(with = "serde_bytes")]
        layout: Vec<u8>,
        next: u32,
    },
    Opened {
        id: u32,
        pid: i32,
    },
    Failed {
        id: u32,
        message: String,
    },
    Output {
        id: u32,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    Closed {
        id: u32,
    },
    Taken,
}

pub fn send(to: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    let body = postcard::to_stdvec(message).map_err(io::Error::other)?;
    let length = u32::try_from(body.len()).map_err(io::Error::other)?;
    let mut frame = Vec::with_capacity(body.len() + 4);
    frame.extend_from_slice(&length.to_le_bytes());
    frame.extend_from_slice(&body);
    to.write_all(&frame)
}

pub fn receive<T: DeserializeOwned>(from: &mut impl Read) -> io::Result<T> {
    let mut length = [0; 4];
    from.read_exact(&mut length)?;
    let length = u64::from(u32::from_le_bytes(length));
    let mut body = Vec::with_capacity(length.min(1 << 20) as usize);
    if from.take(length).read_to_end(&mut body)? as u64 != length {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    postcard::from_bytes(&body).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_survive_the_trip() {
        let mut wire = Vec::new();
        let bytes = vec![0, 255, 7];
        send(&mut wire, &Request::Input { id: 300, bytes }).unwrap();
        send(&mut wire, &Request::End).unwrap();
        let mut from = wire.as_slice();
        let first = receive(&mut from).unwrap();
        assert!(matches!(first, Request::Input { id: 300, bytes } if bytes == [0, 255, 7]));
        assert!(matches!(receive(&mut from).unwrap(), Request::End));
        assert!(receive::<Request>(&mut from).is_err());
        assert!(receive::<Request>(&mut &wire[..6]).is_err());
    }
}
