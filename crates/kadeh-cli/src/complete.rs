//! Dynamic completion candidates. They read the kadeh home from disk, so Tab works
//! without the service running.

use std::ffi::OsStr;
use std::fs;
use std::path::Path;

use clap_complete::engine::{CompletionCandidate, ValueCompleter};
use kadeh_core::Paths;

/// Sorted names of the subdirectories of `dir`, each with an optional help text.
fn dir_names(dir: &Path, help: impl Fn(&str) -> Option<String>) -> Vec<CompletionCandidate> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.starts_with('.'))
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|n| {
            let h = help(&n);
            CompletionCandidate::new(n.clone()).help(h.map(Into::into))
        })
        .collect()
}

/// Bottle names from `<root>/bottles`.
pub fn bottle_names() -> Vec<CompletionCandidate> {
    dir_names(&Paths::discover().bottles(), |_| None)
}

/// Runtime names from `<root>/runtimes`.
pub fn runtime_names() -> Vec<CompletionCandidate> {
    dir_names(&Paths::discover().runtimes(), |_| None)
}

/// Process ids from `<root>/sessions/<id>`. The help text is the program name from `meta.json`.
pub fn process_ids() -> Vec<CompletionCandidate> {
    let sessions = Paths::discover().sessions();
    let Ok(entries) = fs::read_dir(&sessions) else {
        return Vec::new();
    };
    let mut ids: Vec<(u64, std::path::PathBuf)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let id = e.file_name().to_str()?.parse::<u64>().ok()?;
            Some((id, e.path()))
        })
        .collect();
    ids.sort_by_key(|(id, _)| *id);
    ids.into_iter()
        .map(|(id, dir)| {
            let program = fs::read_to_string(dir.join("meta.json"))
                .ok()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                .and_then(|v| v.get("program").and_then(|p| p.as_str().map(str::to_owned)));
            CompletionCandidate::new(id.to_string()).help(program.map(Into::into))
        })
        .collect()
}

/// Keys of `kadeh bottle set`. After `KEY=` the completer offers the values that key takes.
#[derive(Debug, Clone, Copy)]
pub struct BottleSetKey;

const KEYS: &[(&str, &str)] = &[
    ("graphics=", "graphics backend: wined3d, d3dmetal or dxvk"),
    ("network=", "allow internet access: true or false"),
    ("sandbox=", "run inside the Seatbelt sandbox: true or false"),
    ("avx=", "expose AVX to x86 code: true or false"),
    ("retina=", "Mac driver RetinaMode: true or false"),
    ("debug=", "default WINEDEBUG preset"),
    ("runtime=", "runtime name"),
    ("profile=", "profile: default, cs2, steam or untrusted"),
    ("memory_limit_mb=", "soft RSS limit for the whole bottle, in MB"),
    ("memory_policy=", "warn or kill_helpers"),
    ("kill_first=", "comma-separated exe names killed first under memory pressure"),
    ("restart=", "never or on_failure"),
    ("keep_alive=", "keep wineserver and services running: true or false"),
    ("env.", "extra environment variable: env.NAME=VALUE"),
    ("dll.", "DLL override: dll.NAME=MODE"),
];

fn values_for(key: &str) -> Vec<(String, String)> {
    let fixed = |items: &[(&str, &str)]| -> Vec<(String, String)> {
        items.iter().map(|(v, h)| (v.to_string(), h.to_string())).collect()
    };
    match key {
        "graphics" => fixed(&[("wined3d", "Wine's D3D to OpenGL"), ("d3dmetal", "Apple D3DMetal"), ("dxvk", "DXVK to MoltenVK")]),
        "network" | "sandbox" | "avx" | "retina" | "keep_alive" => fixed(&[("true", ""), ("false", "")]),
        "debug" => fixed(&[
            ("off", "-all"),
            ("errors", "default"),
            ("crash", "crashes and DLL loading"),
            ("graphics", "graphics stack"),
            ("input", "mouse and keyboard"),
            ("sync", "hangs and deadlocks"),
            ("full", "everything"),
        ]),
        "profile" => fixed(&[
            ("default", "plain app"),
            ("cs2", "Counter-Strike 2 through Steam"),
            ("steam", "Steam client and DX11/12 games"),
            ("untrusted", "sandbox on, network off"),
        ]),
        "memory_policy" => fixed(&[("warn", "log only"), ("kill_helpers", "kill kill_first processes")]),
        "restart" => fixed(&[("never", ""), ("on_failure", "restart on crash")]),
        "runtime" => runtime_names()
            .into_iter()
            .map(|c| (c.get_value().to_string_lossy().into_owned(), String::new()))
            .collect(),
        _ => Vec::new(),
    }
}

impl ValueCompleter for BottleSetKey {
    fn complete(&self, current: &OsStr) -> Vec<CompletionCandidate> {
        let cur = current.to_string_lossy().into_owned();
        if let Some((key, _)) = cur.split_once('=') {
            return values_for(key)
                .into_iter()
                .map(|(v, h)| {
                    let value = format!("{key}={v}");
                    CompletionCandidate::new(value.clone())
                        .help(if h.is_empty() { None } else { Some(h.into()) })
                })
                .filter(|c| c.get_value().to_string_lossy().starts_with(cur.as_str()))
                .collect();
        }
        KEYS.iter()
            .filter(|(k, _)| k.starts_with(cur.as_str()))
            .map(|(k, h)| CompletionCandidate::new(*k).help(Some((*h).into())))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_then_values() {
        let keys = BottleSetKey.complete(OsStr::new("gr"));
        let names: Vec<String> = keys.iter().map(|c| c.get_value().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["graphics="]);

        let values = BottleSetKey.complete(OsStr::new("graphics=d"));
        let names: Vec<String> = values.iter().map(|c| c.get_value().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["graphics=d3dmetal", "graphics=dxvk"]);
    }
}
