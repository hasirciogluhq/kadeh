//! Capture format written by kadeh-probe: NDJSON, one JSON object per line.
//!
//! Event lines, in the order they were received:
//! - `{"type":"raw","t":T,"x":LAST_X,"y":LAST_Y,"flags":F}`: a WM_INPUT mouse report.
//!   `flags & 1` is MOUSE_MOVE_ABSOLUTE; then x and y are absolute coordinates.
//! - `{"type":"move","t":T,"x":X,"y":Y}`: WM_MOUSEMOVE, client coordinates.
//! - `{"type":"warp","t":T,"x":X,"y":Y}`: SetCursorPos target, screen coordinates.
//!
//! `t` is a QueryPerformanceCounter value; the frequency is in the meta line.
//! The last line is `{"type":"meta",...}`.

use std::io::{self, Write};

use serde::{Deserialize, Serialize};

/// Bit of `RAWMOUSE.usFlags` that marks absolute coordinates.
pub const MOUSE_MOVE_ABSOLUTE: u16 = 0x01;

/// Format version. Bump when a field changes meaning.
pub const VERSION: u32 = 1;

/// One received event. Kept small: the probe stores these in its hot loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Record {
    Raw { t: i64, x: i32, y: i32, flags: u16 },
    Move { t: i64, x: i32, y: i32 },
    Warp { t: i64, x: i32, y: i32 },
    /// A window message that tells whether the window is active and receives clicks.
    Msg { t: i64, msg: u32, x: i32, y: i32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub version: u32,
    pub qpc_hz: i64,
    pub start: i64,
    pub end: i64,
    pub recenter: bool,
    pub client: ClientRect,
    pub raw_events: u64,
    pub move_events: u64,
    pub warp_events: u64,
    #[serde(default)]
    pub msg_events: u64,
    pub dropped: u64,
    /// Why the probe stopped.
    pub reason: Reason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reason {
    Timeout,
    Escape,
    Closed,
}

/// Client area in screen coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// A capture read back from NDJSON.
#[derive(Debug, Clone, PartialEq)]
pub struct Capture {
    pub meta: Meta,
    /// Event records only, in file order.
    pub events: Vec<Record>,
}

#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    #[error("line {line}: {source}")]
    Line { line: usize, source: serde_json::Error },
    #[error("capture has no meta line (was the probe killed before it finished?)")]
    NoMeta,
}

/// One NDJSON line. The probe writes these; `Record` and `Meta` convert to and from them.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Line {
    Raw { t: i64, x: i32, y: i32, flags: u16 },
    Move { t: i64, x: i32, y: i32 },
    Warp { t: i64, x: i32, y: i32 },
    Msg { t: i64, msg: u32, x: i32, y: i32 },
    Meta(Meta),
}

impl From<Record> for Line {
    fn from(r: Record) -> Self {
        match r {
            Record::Raw { t, x, y, flags } => Line::Raw { t, x, y, flags },
            Record::Move { t, x, y } => Line::Move { t, x, y },
            Record::Warp { t, x, y } => Line::Warp { t, x, y },
            Record::Msg { t, msg, x, y } => Line::Msg { t, msg, x, y },
        }
    }
}

/// Write the events and the meta line. Used by the probe at exit.
pub fn write<W: Write>(out: &mut W, events: &[Record], meta: &Meta) -> io::Result<()> {
    for ev in events {
        serde_json::to_writer(&mut *out, &Line::from(*ev)).map_err(io::Error::other)?;
        out.write_all(b"\n")?;
    }
    serde_json::to_writer(&mut *out, &Line::Meta(*meta)).map_err(io::Error::other)?;
    out.write_all(b"\n")
}

/// Parse a whole capture file.
pub fn parse(text: &str) -> Result<Capture, ParseError> {
    let mut events = Vec::new();
    let mut meta = None;
    for (i, text_line) in text.lines().enumerate() {
        if text_line.trim().is_empty() {
            continue;
        }
        let line: Line =
            serde_json::from_str(text_line).map_err(|source| ParseError::Line { line: i + 1, source })?;
        match line {
            Line::Raw { t, x, y, flags } => events.push(Record::Raw { t, x, y, flags }),
            Line::Move { t, x, y } => events.push(Record::Move { t, x, y }),
            Line::Warp { t, x, y } => events.push(Record::Warp { t, x, y }),
            Line::Msg { t, msg, x, y } => events.push(Record::Msg { t, msg, x, y }),
            Line::Meta(m) => meta = Some(m),
        }
    }
    let meta = meta.ok_or(ParseError::NoMeta)?;
    Ok(Capture { meta, events })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta() -> Meta {
        Meta {
            version: VERSION,
            qpc_hz: 10_000_000,
            start: 100,
            end: 900,
            recenter: true,
            client: ClientRect { x: 10, y: 20, w: 1280, h: 720 },
            raw_events: 1,
            move_events: 1,
            warp_events: 1,
            msg_events: 1,
            dropped: 0,
            reason: Reason::Escape,
        }
    }

    #[test]
    fn round_trip() {
        let events = [
            Record::Raw { t: 150, x: -1, y: 0, flags: 0 },
            Record::Move { t: 151, x: 640, y: 360 },
            Record::Warp { t: 152, x: 650, y: 380 },
            Record::Msg { t: 153, msg: 0x0006, x: 0, y: 0 },
        ];
        let mut buf = Vec::new();
        write(&mut buf, &events, &meta()).unwrap();
        let text = String::from_utf8(buf).unwrap();
        let cap = parse(&text).unwrap();
        assert_eq!(cap.meta, meta());
        assert_eq!(cap.events, events);
    }

    #[test]
    fn raw_line_uses_type_tag() {
        let line = serde_json::to_string(&Line::from(Record::Raw { t: 1, x: 2, y: 3, flags: 1 })).unwrap();
        assert_eq!(line, r#"{"type":"raw","t":1,"x":2,"y":3,"flags":1}"#);
    }

    #[test]
    fn capture_without_meta_is_an_error() {
        let err = parse(r#"{"type":"move","t":1,"x":1,"y":1}"#).unwrap_err();
        assert!(matches!(err, ParseError::NoMeta));
    }

    #[test]
    fn bad_line_reports_its_number() {
        let err = parse("{\"type\":\"move\",\"t\":1,\"x\":1,\"y\":1}\nnot json\n").unwrap_err();
        assert!(matches!(err, ParseError::Line { line: 2, .. }));
    }
}
