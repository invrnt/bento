//! Shell completion scripts generated from the command catalog (static tables, no runtime callback).

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::catalog::{Command, all_commands, global_args};
use crate::errors::{CliError, EXIT_USAGE};

pub const SHELLS: &[&str] = &["bash", "zsh", "fish", "powershell"];

fn global_long_flags() -> Vec<&'static str> {
    global_args()
        .iter()
        .flat_map(|item| item.flags.clone())
        .filter(|flag| flag.starts_with("--"))
        .collect()
}

/// `"vault recovery"` → subcommands and flags available after those words; `""` is the top level.
pub fn completion_table() -> BTreeMap<String, Vec<String>> {
    completion_table_for(all_commands())
}

pub fn completion_table_for(all: &[Command]) -> BTreeMap<String, Vec<String>> {
    let global_flags = global_long_flags();
    let commands: Vec<&Command> = all.iter().filter(|command| !command.hidden).collect();
    let mut table: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for command in &commands {
        let parent = command.path[..command.path.len().saturating_sub(1)].join(" ");
        if let Some(last) = command.path.last() {
            table.entry(parent).or_default().push(last.to_string());
        }
    }
    for command in &commands {
        let key = command.path.join(" ");
        let mut args = command.args.clone();
        if let Some(child) = command.default_child {
            let mut child_path = command.path.clone();
            child_path.push(child);
            if let Some(child_command) = commands.iter().find(|c| c.path == child_path) {
                args.extend(child_command.args.iter().cloned());
            }
        }
        let words = table.entry(key).or_default();
        for item in &args {
            words.extend(
                item.flags
                    .iter()
                    .filter(|flag| flag.starts_with('-'))
                    .map(|flag| flag.to_string()),
            );
            if item.positional() {
                if let Some(choices) = &item.options.choices {
                    words.extend(choices.iter().map(|choice| choice.to_string()));
                }
            }
        }
        words.extend(global_flags.iter().map(|flag| flag.to_string()));
    }
    let top = table.entry(String::new()).or_default();
    top.extend(global_flags.iter().map(|flag| flag.to_string()));
    top.push("--version".into());
    top.push("--help".into());
    table
        .into_iter()
        .map(|(key, mut words)| {
            words.sort();
            words.dedup();
            (key, words)
        })
        .collect()
}

pub fn completion_script(shell: &str) -> Result<String, CliError> {
    let table = completion_table();
    match shell {
        "bash" => Ok(bash(&table)),
        "zsh" => Ok(format!(
            "#compdef bento\nautoload -U +X bashcompinit && bashcompinit\n{}",
            bash(&table)
        )),
        "fish" => Ok(fish(&table)),
        "powershell" => Ok(powershell(&table)),
        other => {
            let mut details = Map::new();
            details.insert("shell".into(), Value::String(other.to_string()));
            Err(CliError::new("usage_error", "Unknown shell", details, Some(EXIT_USAGE)))
        }
    }
}

pub fn bash(table: &BTreeMap<String, Vec<String>>) -> String {
    let entries = table
        .iter()
        .map(|(key, words)| format!("  [\"{}\"]=\"{}\"", format!("bento {key}").trim(), words.join(" ")))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        r#"# bento completion (bash). Install: bento completion bash > ~/.local/share/bash-completion/completions/bento
declare -gA _BENTO_WORDS=(
{entries}
)
_bento() {{
  local cur="${{COMP_WORDS[COMP_CWORD]}}" path="bento" word candidate
  local i
  for ((i = 1; i < COMP_CWORD; i++)); do
    word="${{COMP_WORDS[i]}}"
    [[ "$word" == -* ]] && continue
    candidate="$path $word"
    [[ -n "${{_BENTO_WORDS[$candidate]+x}}" ]] && path="$candidate"
  done
  local words="${{_BENTO_WORDS[$path]}}" subs=""
  if [[ "$cur" == -* ]]; then
    COMPREPLY=($(compgen -W "$words" -- "$cur"))
    return
  fi
  for word in $words; do [[ "$word" != -* ]] && subs+="$word "; done
  COMPREPLY=($(compgen -W "$subs" -- "$cur"))
}}
complete -o default -F _bento bento
"#
    )
}

pub fn fish(table: &BTreeMap<String, Vec<String>>) -> String {
    let global_flags = global_long_flags();
    let mut lines = vec![
        "# bento completion (fish). Install: bento completion fish > ~/.config/fish/completions/bento.fish".to_string(),
    ];
    lines.extend(
        global_flags
            .iter()
            .map(|flag| format!("complete -c bento -l {}", &flag[2..])),
    );
    for (key, words) in table {
        let subcommands: Vec<&str> = words
            .iter()
            .filter(|w| !w.starts_with('-'))
            .map(String::as_str)
            .collect();
        let flags: Vec<&str> = words
            .iter()
            .filter(|w| w.starts_with("--") && !global_flags.contains(&w.as_str()))
            .map(String::as_str)
            .collect();
        let condition = if key.is_empty() {
            "__fish_use_subcommand".to_string()
        } else {
            key.split(' ')
                .map(|part| format!("__fish_seen_subcommand_from {part}"))
                .collect::<Vec<_>>()
                .join(" && ")
        };
        if !subcommands.is_empty() {
            lines.push(format!(
                "complete -c bento -f -n '{condition}' -a '{}'",
                subcommands.join(" ")
            ));
        }
        for flag in flags {
            lines.push(format!("complete -c bento -n '{condition}' -l {}", &flag[2..]));
        }
    }
    format!("{}\n", lines.join("\n"))
}

fn ps_quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', "''"))
}

pub fn powershell(table: &BTreeMap<String, Vec<String>>) -> String {
    let entries = table
        .iter()
        .map(|(key, words)| {
            format!(
                "  '{key}' = @({})",
                words.iter().map(|w| ps_quote(w)).collect::<Vec<_>>().join(", ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        r#"# bento completion (PowerShell). Install: bento completion powershell | Out-String | Invoke-Expression
$BentoWords = @{{
{entries}
}}
Register-ArgumentCompleter -Native -CommandName bento -ScriptBlock {{
  param($wordToComplete, $commandAst, $cursorPosition)
  $path = ''
  foreach ($element in $commandAst.CommandElements | Select-Object -Skip 1) {{
    $word = $element.ToString()
    if ($word -eq $wordToComplete) {{ break }}
    if ($word.StartsWith('-')) {{ continue }}
    $candidate = if ($path) {{ "$path $word" }} else {{ $word }}
    if ($BentoWords.ContainsKey($candidate)) {{ $path = $candidate }}
  }}
  $BentoWords[$path] | Where-Object {{ $_ -like "$wordToComplete*" }} | ForEach-Object {{
    [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_)
  }}
}}
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{ArgOptions, arg};

    fn sample() -> Vec<Command> {
        vec![
            Command {
                path: vec!["vault"],
                summary_en: "Vault",
                summary_es: "Bóveda",
                ..Command::default()
            },
            Command {
                path: vec!["vault", "status"],
                summary_en: "Status",
                summary_es: "Estado",
                runnable: true,
                args: vec![arg(
                    &["--watch"],
                    "w",
                    "w",
                    ArgOptions {
                        action: Some("store_true"),
                        ..ArgOptions::default()
                    },
                )],
                ..Command::default()
            },
            Command {
                path: vec!["completion"],
                summary_en: "c",
                summary_es: "c",
                runnable: true,
                args: vec![arg(
                    &["shell"],
                    "s",
                    "s",
                    ArgOptions {
                        choices: Some(SHELLS.to_vec()),
                        ..ArgOptions::default()
                    },
                )],
                ..Command::default()
            },
            Command {
                path: vec!["secret"],
                hidden: true,
                runnable: true,
                ..Command::default()
            },
        ]
    }

    #[test]
    fn table_covers_the_catalog() {
        let table = completion_table_for(&sample());
        assert!(table[""].contains(&"vault".to_string()));
        assert!(table[""].contains(&"--version".to_string()));
        assert!(!table[""].contains(&"secret".to_string()));
        assert!(table["vault"].contains(&"status".to_string()));
        assert!(table["vault status"].contains(&"--watch".to_string()));
        assert!(table["vault status"].contains(&"--json".to_string()));
        assert!(table["completion"].contains(&"bash".to_string()));
        let script = bash(&table);
        assert!(script.contains("[\"bento vault status\"]="));
        assert!(fish(&table).contains("__fish_seen_subcommand_from vault && __fish_seen_subcommand_from status"));
        assert!(powershell(&table).contains("'vault status' = @("));
    }
}
