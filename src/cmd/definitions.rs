use crate::utils;
use anyhow::{Result, ensure};
use std::{collections::BTreeMap, fs, io::Read, path::Path};

pub(super) fn read_text(root: &Path, relative: &Path) -> Result<String> {
    const LIMIT: u64 = 1024 * 1024;
    let path = root.join(relative);
    utils::check_managed_path(root, &path)?;
    let meta = fs::symlink_metadata(&path)?;
    ensure!(
        meta.is_file() && meta.len() <= LIMIT,
        "Expected a regular file up to 1 MiB"
    );
    let mut text = String::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_string(&mut text)?;
    ensure!(
        text.len() as u64 <= LIMIT && !text.contains('\0'),
        "Expected UTF-8 text up to 1 MiB"
    );
    Ok(text)
}

#[derive(Default)]
pub(super) struct Names {
    pub(super) lines: BTreeMap<String, usize>,
    pub(super) uncertain: bool,
}

impl Names {
    fn record(&mut self, name: &str, line: usize) {
        if name.is_empty()
            || name.starts_with('-')
            || !name
                .chars()
                .all(|c| c.is_alphanumeric() || "_-.+:@%".contains(c))
        {
            self.uncertain = true;
        } else {
            self.lines.entry(name.to_owned()).or_insert(line);
        }
    }
}

#[derive(Default)]
pub(super) struct Definitions {
    pub(super) changes_completion_state: bool,
    pub(super) functions: Names,
    pub(super) completions: Names,
}

impl Definitions {
    fn command(&mut self, words: &[String], line: usize) {
        let Some((command, args)) = words.split_first() else {
            return;
        };
        match command.as_str() {
            "function" => self
                .functions
                .record(args.first().map_or("", String::as_str), line),
            "complete" => self.completion(args, line),
            "builtin" if args.first().is_some_and(|a| a == "complete") => {
                self.completion(&args[1..], line)
            }
            "eval" | "source" | "." => {
                self.functions.uncertain = true;
                self.completions.uncertain = true;
            }
            "alias" => self.functions.uncertain = true,
            "functions"
                if args
                    .iter()
                    .any(|arg| matches!(arg.as_str(), "-c" | "--copy")) =>
            {
                self.functions.uncertain = true
            }
            _ => (),
        }
    }

    fn completion(&mut self, args: &[String], line: usize) {
        let mut names = Vec::new();
        let mut args = args.iter().map(String::as_str);
        while let Some(arg) = args.next() {
            let short = arg
                .strip_prefix('-')
                .unwrap_or_default()
                .trim_start_matches(['f', 'F', 'k', 'r', 'x']);
            match arg {
                "--erase" | "--do-complete" | "--path" => {
                    self.changes_completion_state = true;
                    return;
                }
                _ if short.starts_with(['e', 'C', 'p']) => {
                    self.changes_completion_state = true;
                    return;
                }
                "--command" => names.push(args.next().unwrap_or_default()),
                _ if short == "c" => names.push(args.next().unwrap_or_default()),
                _ if !arg.starts_with('-') => names.push(arg),
                "--arguments" | "--condition" | "--description" | "--short-option"
                | "--long-option" | "--old-option" | "--short" | "--long" | "--old" => {
                    args.next();
                }
                _ if short.starts_with('w') || arg == "--wraps" || arg.starts_with("--wraps=") => {
                    self.changes_completion_state = true;
                    if short == "w" || arg == "--wraps" {
                        args.next();
                    }
                }
                _ if matches!(short, "a" | "n" | "d" | "s" | "l" | "o") => {
                    args.next();
                }
                _ => {
                    if let Some(name) = arg
                        .strip_prefix("--command=")
                        .or_else(|| short.strip_prefix('c'))
                    {
                        names.push(name);
                    }
                }
            }
        }
        if names.is_empty() {
            self.completions.uncertain = true;
        }
        for name in names {
            self.completions.record(name, line);
        }
    }

    pub(super) fn scan(text: &str) -> Self {
        let mut found = Self::default();
        let mut words = Vec::new();
        let mut word = String::new();
        let mut started = false;
        let mut quote = None;
        let mut depth = 0usize;
        let mut chars = text.chars().peekable();
        let (mut line, mut start) = (1, 1);
        while let Some(c) = chars.next() {
            match c {
                '\\' => match chars.next() {
                    Some('\n') => line += 1,
                    _ => word.push('\\'),
                },
                _ if quote == Some(c) => quote = None,
                _ if quote.is_some() => word.push(c),
                '\'' | '"' => {
                    started = true;
                    quote = Some(c);
                }
                '#' if !started && word.is_empty() => {
                    while chars.next_if(|&c| c != '\n').is_some() {}
                }
                '(' => {
                    depth += 1;
                    word.push(c);
                }
                ')' => {
                    depth = depth.saturating_sub(1);
                    word.push(c);
                }
                _ if depth > 0 => word.push(c),
                ' ' | '\t' | '\r' | '\n' | ';' | '|' | '&' => {
                    if started || !word.is_empty() {
                        words.push(std::mem::take(&mut word));
                        started = false;
                    }
                    if matches!(c, '\n' | ';' | '|' | '&') {
                        found.command(&words, start);
                        words.clear();
                    }
                }
                _ => word.push(c),
            }
            if c == '\n' {
                line += 1;
            }
            if !started && word.is_empty() && words.is_empty() {
                start = line;
            }
        }
        if quote.is_some() || depth > 0 {
            found.functions.uncertain = true;
            found.completions.uncertain = true;
        } else {
            if started || !word.is_empty() {
                words.push(word);
            }
            found.command(&words, start);
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::Definitions;

    #[test]
    fn only_literal_targets_count_as_declarations() {
        let found = Definitions::scan(
            r#"echo 'text;
function fake; end'
# function ignored
function 'real-name' -d "a ; function nope"; end; function other; end
function $dynamic; end
complete -c one --command 'two' -a '-cthree' -d 'SECRET'
builtin complete -cfour \
    --command=five
complete -c removed -e
complete -c erased -fe
complete -c one -fa three
complete six -a '' -d '-cthree'
complete -fc seven -a thing
complete -c '' -d '-cthree'
complete -c $computed
echo (printf '%s' 'function fake; complete -c fake')
"#,
        );
        assert_eq!(
            found.functions.lines.keys().collect::<Vec<_>>(),
            ["other", "real-name"]
        );
        assert_eq!(found.functions.lines["other"], 4);
        assert!(found.functions.uncertain);
        assert_eq!(
            found.completions.lines.keys().collect::<Vec<_>>(),
            ["five", "four", "one", "seven", "six", "two"]
        );
        assert_eq!(found.completions.lines["five"], 7);
        assert!(found.completions.uncertain);
    }
}
