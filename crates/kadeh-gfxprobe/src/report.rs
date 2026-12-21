//! The result record and its one-line JSON form (the stdout contract). Pure, so it is unit tested on the host.

use crate::stats::Stats;

/// Facts learned while the probe runs. Each field stays `None` until known.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Info {
    pub adapter: Option<String>,
    pub feature_level: Option<String>,
    pub vk_api_version: Option<String>,
    pub present_mode: Option<String>,
}

/// One run result. `api` is the `--api` string, or `None` when it was never given.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub api: Option<String>,
    pub ok: bool,
    pub error: Option<String>,
    pub info: Info,
    pub stats: Stats,
}

impl Report {
    /// Renders the report as a single JSON object without a trailing newline.
    pub fn to_json(&self) -> String {
        let fields: [(&str, String); 13] = [
            ("api", opt_str(self.api.as_deref())),
            ("ok", if self.ok { "true" } else { "false" }.to_string()),
            ("error", opt_str(self.error.as_deref())),
            ("adapter", opt_str(self.info.adapter.as_deref())),
            ("feature_level", opt_str(self.info.feature_level.as_deref())),
            ("vk_api_version", opt_str(self.info.vk_api_version.as_deref())),
            ("present_mode", opt_str(self.info.present_mode.as_deref())),
            ("frames", self.stats.frames.to_string()),
            ("seconds", num(self.stats.seconds)),
            ("avg_fps", num(self.stats.avg_fps)),
            ("frame_ms_p50", num(self.stats.frame_ms_p50)),
            ("frame_ms_p99", num(self.stats.frame_ms_p99)),
            ("frame_ms_max", num(self.stats.frame_ms_max)),
        ];
        let body: Vec<String> = fields
            .iter()
            .map(|(key, value)| format!("\"{key}\":{value}"))
            .collect();
        format!("{{{}}}", body.join(","))
    }
}

/// JSON string literal with quotes and backslashes escaped. Control characters become spaces,
/// so the output never spans two lines.
pub fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Converts a NUL-terminated (or full) UTF-16 buffer, such as a DXGI adapter description, to a string.
pub fn utf16_to_string(units: &[u16]) -> String {
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

fn opt_str(value: Option<&str>) -> String {
    match value {
        Some(text) => json_string(text),
        None => "null".to_string(),
    }
}

/// Rounds to two decimals. Non-finite values are written as 0.
fn num(value: f64) -> String {
    if !value.is_finite() {
        return "0.00".to_string();
    }
    let rounded = (value * 100.0).round() / 100.0;
    format!("{rounded:.2}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_quotes_backslashes_and_controls() {
        assert_eq!(json_string("a\"b\\c"), r#""a\"b\\c""#);
        assert_eq!(json_string("line1\nline2\tend"), "\"line1 line2 end\"");
        assert_eq!(json_string("Apple M3"), "\"Apple M3\"");
        assert_eq!(json_string(""), "\"\"");
    }

    #[test]
    fn utf16_stops_at_nul() {
        let units: Vec<u16> = "Apple M3\0junk".encode_utf16().collect();
        assert_eq!(utf16_to_string(&units), "Apple M3");
        let full: Vec<u16> = "GPU".encode_utf16().collect();
        assert_eq!(utf16_to_string(&full), "GPU");
    }

    #[test]
    fn success_line_has_contract_shape() {
        let report = Report {
            api: Some("d3d11".into()),
            ok: true,
            error: None,
            info: Info {
                adapter: Some("Apple M3".into()),
                feature_level: Some("11_1".into()),
                ..Info::default()
            },
            stats: Stats {
                frames: 1234,
                seconds: 10.0,
                avg_fps: 123.4,
                frame_ms_p50: 8.1,
                frame_ms_p99: 12.3,
                frame_ms_max: 20.0,
            },
        };
        assert_eq!(
            report.to_json(),
            r#"{"api":"d3d11","ok":true,"error":null,"adapter":"Apple M3","feature_level":"11_1","vk_api_version":null,"present_mode":null,"frames":1234,"seconds":10.00,"avg_fps":123.40,"frame_ms_p50":8.10,"frame_ms_p99":12.30,"frame_ms_max":20.00}"#
        );
    }

    #[test]
    fn error_line_uses_zero_numbers_and_escaped_text() {
        let report = Report {
            api: None,
            ok: false,
            error: Some("bad \"thing\"\nhere".into()),
            info: Info::default(),
            stats: Stats::default(),
        };
        let json = report.to_json();
        assert!(json.starts_with(r#"{"api":null,"ok":false,"error":"bad \"thing\" here","#));
        assert!(json.ends_with(r#""frames":0,"seconds":0.00,"avg_fps":0.00,"frame_ms_p50":0.00,"frame_ms_p99":0.00,"frame_ms_max":0.00}"#));
        assert!(!json.contains('\n'));
    }

    #[test]
    fn non_finite_numbers_become_zero() {
        assert_eq!(num(f64::NAN), "0.00");
        assert_eq!(num(f64::INFINITY), "0.00");
        assert_eq!(num(2.5), "2.50");
        assert_eq!(num(8.1234), "8.12");
    }
}
