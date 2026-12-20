//! `kadeh completions SHELL` (print the registration line) and `kadeh completions install`
//! (write it into the shell rc file, replacing an earlier install in place).

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap_complete::Shell;

use crate::cli::{CompletionsAction, CompletionsArgs};
use crate::out;

const BIN: &str = "kadeh";
const START: &str = "# >>> kadeh completion >>>";
const END: &str = "# <<< kadeh completion <<<";

pub fn run(args: CompletionsArgs) -> Result<i32> {
    match args.action {
        Some(CompletionsAction::Install { shell }) => install(shell),
        None => match args.shell {
            Some(shell) => {
                print!("{}", registration(shell));
                Ok(0)
            }
            None => {
                println!("usage: kadeh completions SHELL | kadeh completions install [SHELL]");
                Ok(2)
            }
        },
    }
}

/// The lines that load dynamic completion for `shell`, without markers.
pub fn block(shell: Shell) -> String {
    match shell {
        Shell::Zsh => format!(
            "(( $+functions[compdef] )) || {{ autoload -Uz compinit && compinit; }}\n\
             zstyle ':completion:*:*:{BIN}:*' menu select\n\
             command -v {BIN} >/dev/null && source <(COMPLETE=zsh {BIN})\n"
        ),
        Shell::Bash => format!("command -v {BIN} >/dev/null && source <(COMPLETE=bash {BIN})\n"),
        Shell::Fish => format!("command -q {BIN}; and COMPLETE=fish {BIN} | source\n"),
        other => format!("# completion for {other}: eval the output of `COMPLETE={} {BIN}`\n", shell_name(other)),
    }
}

/// What `completions SHELL` prints: the block with a comment on where it goes.
fn registration(shell: Shell) -> String {
    let rc = match shell {
        Shell::Zsh => "~/.zshrc",
        Shell::Bash => "~/.bashrc",
        Shell::Fish => "~/.config/fish/config.fish",
        _ => "your shell startup file",
    };
    format!("# add to {rc}, after compinit:\n{}", block(shell))
}

fn shell_name(shell: Shell) -> &'static str {
    match shell {
        Shell::Zsh => "zsh",
        Shell::Bash => "bash",
        Shell::Fish => "fish",
        Shell::Elvish => "elvish",
        Shell::PowerShell => "powershell",
        _ => "shell",
    }
}

/// The rc file of `shell`.
fn rc_file(shell: Shell) -> Result<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).context("HOME is not set")?;
    Ok(match shell {
        Shell::Zsh => match std::env::var_os("ZDOTDIR").filter(|v| !v.is_empty()) {
            Some(dir) => PathBuf::from(dir).join(".zshrc"),
            None => home.join(".zshrc"),
        },
        Shell::Bash => home.join(".bashrc"),
        Shell::Fish => home.join(".config/fish/config.fish"),
        other => bail!("automatic install is not supported for {other}; use `kadeh completions {}`", shell_name(other)),
    })
}

fn shell_from_env() -> Result<Shell> {
    let shell = std::env::var("SHELL").unwrap_or_default();
    let name = shell.rsplit('/').next().unwrap_or("");
    match name {
        "zsh" => Ok(Shell::Zsh),
        "bash" => Ok(Shell::Bash),
        "fish" => Ok(Shell::Fish),
        _ => bail!("cannot tell the shell from $SHELL; pass it: kadeh completions install zsh"),
    }
}

fn install(shell: Option<Shell>) -> Result<i32> {
    let shell = match shell {
        Some(s) => s,
        None => shell_from_env()?,
    };
    let path = rc_file(shell)?;
    let existing = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let updated = upsert(&existing, &block(shell));
    if updated == existing {
        println!("completion is already installed in {}", path.display());
        return Ok(0);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // Write in place: fs::write follows a symlinked rc file and keeps it a symlink.
    fs::write(&path, updated).with_context(|| format!("writing {}", path.display()))?;
    println!("{} completion installed in {}", out::green("ok:"), path.display());
    println!("open a new shell, or run: source {}", path.display());
    Ok(0)
}

/// Put `block` between the markers in `text`. An existing marked block is replaced in
/// place; otherwise the marked block is appended.
pub fn upsert(text: &str, block: &str) -> String {
    let marked = format!("{START}\n{block}{END}\n");
    if let Some(start) = text.find(START)
        && let Some(rel_end) = text[start..].find(END)
    {
        let end = start + rel_end + END.len();
        // Keep whatever followed the end marker, including its newline.
        let tail = text[end..].strip_prefix('\n').unwrap_or(&text[end..]);
        return format!("{}{}{}", &text[..start], marked, tail);
    }
    let mut out = text.to_owned();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out.push_str(&marked);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_appends_then_replaces_in_place() {
        let first = upsert("export FOO=1\n", &block(Shell::Zsh));
        assert_eq!(first.matches(START).count(), 1);
        assert!(first.starts_with("export FOO=1\n\n"));

        let again = upsert(&first, &block(Shell::Zsh));
        assert_eq!(again, first, "second install must not change the file");

        let after = format!("{first}alias ll=ls\n");
        let replaced = upsert(&after, "echo new\n");
        assert_eq!(replaced.matches(START).count(), 1);
        assert!(replaced.contains("echo new"));
        assert!(replaced.ends_with("alias ll=ls\n"));
    }

    #[test]
    fn install_into_empty_file() {
        let text = upsert("", &block(Shell::Bash));
        assert!(text.starts_with(START));
        assert!(text.trim_end().ends_with(END));
    }
}
