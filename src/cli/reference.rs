use super::Cli;
use clap::{Command, CommandFactory, Parser};
use std::collections::{BTreeMap, BTreeSet};

const REFERENCE: &str = include_str!("../../docs/commands.md");
const README: &str = include_str!("../../README.md");

fn flags(text: &str) -> BTreeSet<&str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .filter(|s| s.starts_with("--") && s.len() > 2 && !s.starts_with("---"))
        .collect()
}

fn check_flags(command: &Command, section: &str) {
    let mut expected = BTreeSet::new();
    for arg in command.get_arguments() {
        if command.get_name() != "pez" && (arg.is_global_set() || arg.get_long() == Some("help")) {
            continue;
        }
        if let Some(long) = arg.get_long() {
            expected.insert(format!("--{long}"));
        }
        for alias in arg.get_visible_aliases().unwrap_or_default() {
            expected.insert(format!("--{alias}"));
        }
    }
    let documented = flags(section);
    for option in &expected {
        assert!(
            documented.contains(option.as_str()),
            "Missing {option} in {}",
            command.get_name()
        );
    }
    for cell in section
        .lines()
        .filter_map(|l| l.strip_prefix("| "))
        .map(|row| row.split('|').next().unwrap())
    {
        for option in flags(cell) {
            assert!(
                expected.contains(option),
                "Stale option {option} in {}",
                command.get_name()
            );
        }
    }
}

#[test]
fn command_reference_matches_clap() {
    let mut cli = Cli::command();
    cli.build();
    let mut blocks = REFERENCE.split("\n## ");
    check_flags(&cli, blocks.next().unwrap());
    let mut sections: BTreeMap<_, _> = blocks
        .map(|block| (block.split_whitespace().next().unwrap(), block))
        .collect();
    for command in cli.get_subcommands().filter(|c| c.get_name() != "help") {
        let name = command.get_name();
        let section = sections
            .remove(name)
            .unwrap_or_else(|| panic!("Missing section for {name}"));
        check_flags(command, section);
        for sub in command.get_subcommands().filter(|c| c.get_name() != "help") {
            let example = format!("pez {name} {}", sub.get_name());
            assert!(section.contains(&example), "Missing {example}");
            check_flags(sub, section);
        }
    }
    assert!(sections.is_empty(), "Stale sections: {:?}", sections.keys());
}

#[test]
fn documented_shell_examples_parse_without_running_them() {
    for (path, doc) in [
        ("README.md", README),
        ("docs/commands.md", REFERENCE),
        ("docs/install.md", include_str!("../../docs/install.md")),
        (
            "docs/migrate-from-fisher.md",
            include_str!("../../docs/migrate-from-fisher.md"),
        ),
    ] {
        let mut shell = false;
        let mut parsed = false;
        for (n, line) in doc.lines().enumerate() {
            if let Some(language) = line.strip_prefix("```") {
                shell = matches!(language, "fish" | "sh");
                continue;
            }
            let line = line
                .trim()
                .strip_prefix("PEZ_HISTORY=1 ")
                .unwrap_or(line.trim());
            if !shell || !line.starts_with("pez ") {
                continue;
            }
            let example = line
                .replace("[OPTIONS]", "")
                .replace("[PLUGINS]...", "owner/example")
                .replace(['[', ']'], "");
            let argv = example
                .split_ascii_whitespace()
                .take_while(|s| !matches!(*s, "|" | ">" | "<" | "#"));
            let result = Cli::try_parse_from(argv);
            if line == "pez --version" {
                let version = result.unwrap_err();
                assert_eq!(version.kind(), clap::error::ErrorKind::DisplayVersion);
                assert_eq!(
                    version.to_string().trim(),
                    concat!("pez ", env!("CARGO_PKG_VERSION"))
                );
            } else {
                result.unwrap_or_else(|err| panic!("{path}:{} {line}\n{err}", n + 1));
            }
            parsed = true;
        }
        assert!(parsed, "No examples checked in {path}");
    }
}
