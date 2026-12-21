//! Command line of kadeh-probe. Accepts `--name value` and `--name=value`.

/// Parsed options.
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeArgs {
    /// NDJSON capture file (Windows path inside the bottle, or a Z: path under an external Wine).
    pub out: String,
    /// Ready file written once the window is up. Default: `<out>.ready`.
    pub ready: String,
    /// Stop after this many seconds.
    pub seconds: f64,
    /// Move the cursor back to the window centre after every loop turn (SetCursorPos).
    pub recenter: bool,
    /// Client area size in pixels.
    pub width: i32,
    pub height: i32,
}

pub const USAGE: &str = "usage: kadeh-probe --out <file.ndjson> [--seconds N] [--recenter] \
[--width W] [--height H] [--ready <file>]";

pub fn parse<S: AsRef<str>>(argv: &[S]) -> Result<ProbeArgs, String> {
    let mut out = None;
    let mut ready = None;
    let mut seconds = 30.0_f64;
    let mut recenter = false;
    let mut width = 1280;
    let mut height = 720;

    let mut i = 0;
    while i < argv.len() {
        let raw = argv[i].as_ref();
        let (name, inline) = match raw.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v.to_owned())),
            _ => (raw, None),
        };
        let value = |i: &mut usize| -> Result<String, String> {
            if let Some(v) = inline.clone() {
                return Ok(v);
            }
            *i += 1;
            argv.get(*i).map(|s| s.as_ref().to_owned()).ok_or_else(|| format!("{name} needs a value"))
        };
        match name {
            "--out" => out = Some(value(&mut i)?),
            "--ready" => ready = Some(value(&mut i)?),
            "--seconds" => {
                let v = value(&mut i)?;
                seconds = v.parse().map_err(|_| format!("--seconds: `{v}` is not a number"))?;
                if seconds.is_nan() || seconds <= 0.0 {
                    return Err("--seconds must be positive".into());
                }
            }
            "--width" => {
                let v = value(&mut i)?;
                width = v.parse().map_err(|_| format!("--width: `{v}` is not a number"))?;
            }
            "--height" => {
                let v = value(&mut i)?;
                height = v.parse().map_err(|_| format!("--height: `{v}` is not a number"))?;
            }
            "--recenter" => {
                if inline.is_some() {
                    return Err("--recenter takes no value".into());
                }
                recenter = true;
            }
            "--help" | "-h" => return Err(USAGE.into()),
            other => return Err(format!("unknown option `{other}`\n{USAGE}")),
        }
        i += 1;
    }

    let out = out.ok_or_else(|| format!("--out is required\n{USAGE}"))?;
    let ready = ready.unwrap_or_else(|| format!("{out}.ready"));
    Ok(ProbeArgs { out, ready, seconds, recenter, width, height })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_ready_name() {
        let a = parse(&["--out", "C:\\k\\run.ndjson"]).unwrap();
        assert_eq!(a.out, "C:\\k\\run.ndjson");
        assert_eq!(a.ready, "C:\\k\\run.ndjson.ready");
        assert_eq!(a.seconds, 30.0);
        assert!(!a.recenter);
        assert_eq!((a.width, a.height), (1280, 720));
    }

    #[test]
    fn equals_form_and_flags() {
        let a = parse(&["--out=o.ndjson", "--seconds=2.5", "--recenter", "--width", "800"]).unwrap();
        assert_eq!(a.seconds, 2.5);
        assert!(a.recenter);
        assert_eq!(a.width, 800);
    }

    #[test]
    fn out_is_required() {
        assert!(parse(&["--seconds", "1"]).is_err());
    }

    #[test]
    fn bad_numbers_are_rejected() {
        assert!(parse(&["--out", "o", "--seconds", "x"]).is_err());
        assert!(parse(&["--out", "o", "--seconds", "0"]).is_err());
        assert!(parse(&["--out", "o", "--bogus"]).is_err());
    }
}
