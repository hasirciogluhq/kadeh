//! Command line parsing. Pure, so it is unit tested on the host.

use std::fmt;
use std::str::FromStr;

pub const USAGE: &str = "usage: kadeh-gfxprobe.exe --api <d3d11|d3d12|vulkan> [--seconds <N>] [--width <W>] [--height <H>] [--warmup <frames>]";

const FLAGS: [&str; 5] = ["--api", "--seconds", "--width", "--height", "--warmup"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Api {
    D3d11,
    D3d12,
    Vulkan,
}

impl Api {
    pub fn as_str(self) -> &'static str {
        match self {
            Api::D3d11 => "d3d11",
            Api::D3d12 => "d3d12",
            Api::Vulkan => "vulkan",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub api: Api,
    pub seconds: f64,
    pub width: u32,
    pub height: u32,
    pub warmup: u32,
}

/// A parse failure. `api` is the `--api` value when one was given, so the error line can name it.
#[derive(Debug, Clone, PartialEq)]
pub struct CliError {
    pub api: Option<String>,
    pub message: String,
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({USAGE})", self.message)
    }
}

/// Parses `--flag value` pairs. `args` excludes the program name.
pub fn parse<I>(args: I) -> Result<Config, CliError>
where
    I: IntoIterator<Item = String>,
{
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut iter = args.into_iter();
    while let Some(flag) = iter.next() {
        if !FLAGS.contains(&flag.as_str()) {
            return Err(CliError { api: None, message: format!("unknown argument: {flag}") });
        }
        let Some(value) = iter.next() else {
            return Err(CliError { api: None, message: format!("{flag} needs a value") });
        };
        if pairs.iter().any(|(name, _)| *name == flag) {
            return Err(CliError { api: None, message: format!("{flag} given twice") });
        }
        pairs.push((flag, value));
    }

    let api_given = pairs.iter().find(|(f, _)| f == "--api").map(|(_, v)| v.clone());
    let fail = |message: String| CliError { api: api_given.clone(), message };

    let api_text = api_given.clone().ok_or_else(|| fail("--api is required".into()))?;
    let api = match api_text.as_str() {
        "d3d11" => Api::D3d11,
        "d3d12" => Api::D3d12,
        "vulkan" => Api::Vulkan,
        other => return Err(fail(format!("unknown api: {other} (use d3d11, d3d12 or vulkan)"))),
    };

    let seconds: f64 = number(&pairs, "--seconds").map_err(&fail)?.unwrap_or(10.0);
    if !seconds.is_finite() || seconds <= 0.0 || seconds > 3600.0 {
        return Err(fail("--seconds must be greater than 0 and at most 3600".into()));
    }
    let width: u32 = number(&pairs, "--width").map_err(&fail)?.unwrap_or(800);
    let height: u32 = number(&pairs, "--height").map_err(&fail)?.unwrap_or(600);
    if !(1..=8192).contains(&width) || !(1..=8192).contains(&height) {
        return Err(fail("--width and --height must be between 1 and 8192".into()));
    }
    let warmup: u32 = number(&pairs, "--warmup").map_err(&fail)?.unwrap_or(120);
    if warmup > 100_000 {
        return Err(fail("--warmup must be at most 100000".into()));
    }

    Ok(Config { api, seconds, width, height, warmup })
}

fn number<T: FromStr>(pairs: &[(String, String)], flag: &str) -> Result<Option<T>, String> {
    match pairs.iter().find(|(f, _)| f == flag) {
        None => Ok(None),
        Some((_, value)) => value
            .parse::<T>()
            .map(Some)
            .map_err(|_| format!("{flag} is not a valid number: {value}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn defaults_apply() {
        let cfg = parse(args(&["--api", "vulkan"])).unwrap();
        assert_eq!(cfg, Config { api: Api::Vulkan, seconds: 10.0, width: 800, height: 600, warmup: 120 });
    }

    #[test]
    fn all_flags_parse() {
        let cfg = parse(args(&[
            "--api", "d3d12", "--seconds", "2.5", "--width", "1280", "--height", "720", "--warmup", "0",
        ]))
        .unwrap();
        assert_eq!(cfg.api, Api::D3d12);
        assert_eq!(cfg.seconds, 2.5);
        assert_eq!((cfg.width, cfg.height, cfg.warmup), (1280, 720, 0));
    }

    #[test]
    fn missing_api_is_error() {
        let err = parse(args(&["--seconds", "5"])).unwrap_err();
        assert_eq!(err.api, None);
        assert!(err.message.contains("--api is required"));
    }

    #[test]
    fn unknown_api_keeps_name() {
        let err = parse(args(&["--api", "dx9"])).unwrap_err();
        assert_eq!(err.api.as_deref(), Some("dx9"));
    }

    #[test]
    fn unknown_argument_and_missing_value_are_errors() {
        assert!(parse(args(&["--api", "d3d11", "--bogus", "1"])).is_err());
        assert!(parse(args(&["--api", "d3d11", "--width"])).is_err());
        assert!(parse(args(&["--api", "d3d11", "--width", "abc"])).is_err());
    }

    #[test]
    fn duplicate_and_out_of_range_are_errors() {
        assert!(parse(args(&["--api", "d3d11", "--api", "vulkan"])).is_err());
        assert!(parse(args(&["--api", "d3d11", "--seconds", "0"])).is_err());
        assert!(parse(args(&["--api", "d3d11", "--width", "0"])).is_err());
    }
}
