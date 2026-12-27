/// Fish activation script emitter.
///
/// Prints Fish wrapper code to stdout. Keep stdout clean of logs so it can be
/// piped into `source`.
pub(crate) fn run_fish() -> String {
    let script = fish_script();
    print!("{script}");
    script
}

pub(crate) fn report_changed(repo: &crate::models::PluginRepo) {
    use std::io::Write;
    if !crate::hooks_disabled()
        && matches!(
            std::env::var("PEZ_SUPPRESS_EMIT").as_deref(),
            Ok("fish-v1" | "fish-v2")
        )
        && let Err(err) = write!(std::io::stdout().lock(), "pez:changed:{repo}\0")
    {
        tracing::warn!("Failed to report a change to fish: {err}");
    }
}

const WRAPPER_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "-6");

pub(super) enum FishWrapper {
    Active,
    Unconfirmed,
    Mismatch,
}

impl FishWrapper {
    pub(super) fn current() -> Self {
        match std::env::var_os("PEZ_ACTIVE_FISH_VERSION") {
            None => Self::Unconfirmed,
            Some(version) if version == WRAPPER_VERSION => Self::Active,
            Some(_) => Self::Mismatch,
        }
    }

    pub(super) fn message(&self) -> &'static str {
        match self {
            Self::Active => "current fish wrapper is active",
            Self::Unconfirmed => {
                "current fish wrapper unconfirmed. Run `pez activate fish | source` in fish, then `pez activate fish --check`"
            }
            Self::Mismatch => {
                "fish wrapper version mismatch. Reload with `pez activate fish | source`"
            }
        }
    }
}

pub(crate) fn check_fish() -> anyhow::Result<()> {
    let wrapper = FishWrapper::current();
    anyhow::ensure!(
        matches!(wrapper, FishWrapper::Active),
        "{}",
        wrapper.message()
    );
    println!("{}", wrapper.message());
    Ok(())
}

fn fish_script() -> String {
    let version = WRAPPER_VERSION;
    format!(
        r#"
set -l __pez_version "{version}"
if not set -q __pez_activate_version
    or test "$__pez_activate_version" != "$__pez_version"
    or not functions -q pez
    or not functions -q __pez_fish_source_and_emit
    or not functions -q __pez_fish_refresh
    or not functions -q __pez_fish_completion
    set -g __pez_activate_version $__pez_version

    function __pez_fish_source_and_emit --argument-names phase
        while set -q argv[3]
            set -l path "$argv[2]"
            set -l plugin "$argv[3]"
            set -e argv[2..3]
            if test -f "$path"
                source "$path"
                set -l name (string match -rg -- '(?:^|/)([A-Za-z0-9_.-]+)\.fish\z' "$path")
                or continue
                emit -- "$name"_"$phase" "$plugin"
            end
        end
    end

    function __pez_fish_completion --argument-names action path name
        set -l key __pez_completion_(string escape --style=var -- "$path")
        set -l current (builtin complete -c "$name" | string collect)
        if set -q -g $key
            set -l previous "$$key"
            set -e -g $key
            if test "$current" != "$previous"
                contains -- (string replace -r '/[^/]+$' '' -- "$path") $fish_complete_path
                or return
                set -l repeated (string join \n -- "$previous" "$previous" | string collect)
                test "$current" = "$repeated"; or return
            end
            builtin complete -e -c "$name"
            or return
        else if test -n "$current"
            return
        end
        if test "$action" = load
            source "$path"
            set -l added (builtin complete -c "$name" | string collect)
            if test -n "$added"
                set -g $key "$added"
            end
        end
    end

    function __pez_fish_refresh --argument-names action
        while set -q argv[3]
            set -l path "$argv[2]"
            set -l name "$argv[3]"
            set -e argv[2..3]
            if test "$action" = remove
                test -e "$path"; and continue
            else
                test -f "$path"; or continue
            end
            if string match -rq -- '/completions/[^/]+\.fish\z' "$path"
                __pez_fish_completion "$action" "$path" "$name"
            else if test "$action" = remove
                if test (functions --details -- "$name" | string collect) = "$path"
                    functions --erase -- "$name"
                end
            else
                set -l origin (functions --details -- "$name" | string collect)
                if test "$origin" = n/a; or test "$origin" = "$path"
                    source "$path"
                end
            end
        end
    end

    function pez --wraps pez --description "pez with fish event hooks"
        set -l args $argv
        if not argparse --stop-nonopt v/verbose q/quiet jobs= no-hooks -- $argv 2>/dev/null
            or set -q _flag_no_hooks
            or not contains -- "$argv[1]" install upgrade uninstall
            if contains -- "$argv[1]" activate doctor
                set -lx PEZ_ACTIVE_FISH_VERSION "$__pez_activate_version"
                command pez $args
                return $status
            end
            command pez $args
            return $status
        end

        set -l subcmd $argv[1]
        set -l globals $args
        set -e globals[-(count $argv)..-1]
        set -l lookup $globals files --verified-only --format fish-hooks --dir conf.d --from $subcmd --

        set -l definitions $globals files --verified-only --format fish-definitions --from $subcmd --
        if test "$subcmd" = uninstall
            set -a definitions $argv[2..-1]
            set -a lookup $argv[2..-1]
            set -l input /dev/null
            if not argparse v/verbose q/quiet jobs= f/force stdin no-hooks dry-run json format= -- $argv[2..-1] 2>/dev/null
                or set -q _flag_no_hooks
                or set -q _flag_dry_run
                command pez $args
                return $status
            end
            if set -q _flag_stdin; and not set -q argv[1]
                set input (command mktemp)
                or return 1
                if not command cat > "$input"
                    command rm -f -- "$input"
                    return 1
                end
            end
            set -l before (command pez $definitions < "$input" 2>/dev/null | string split0)
            set -l paths (command pez $lookup < "$input" 2>/dev/null | string split0)
            if set -q _flag_json
                __pez_fish_source_and_emit uninstall $paths >&2
            else
                __pez_fish_source_and_emit uninstall $paths
            end
            PEZ_SUPPRESS_EMIT=1 command pez $args < "$input"
            set -l exit_status $status
            if test "$input" != /dev/null
                command rm -f -- "$input"
            end
            if test $exit_status -eq 0
                __pez_fish_refresh remove $before >&2
            end
            return $exit_status
        end

        set -l before (command pez $definitions $argv[2..-1] 2>/dev/null | string split0)
        set -l output (PEZ_SUPPRESS_EMIT=fish-v2 command pez $args | string split0)
        set -l result $pipestatus[1]
        set -q output[1]
        or return $result
        set -l changed (string replace -rf '^pez:changed:' '' -- $output)
        if not set -q changed[1]
            printf '%s' $output
            return $result
        end
        set -l response (string match -rv '^pez:changed:' -- $output)
        if set -q response[1]
            printf '%s' $response
        end
        if test $result -ne 0
            return $result
        end

        set -l phase install
        if test "$subcmd" = upgrade
            set phase update
        end
        set -l after (command pez $definitions -- $changed | string split0)
        __pez_fish_refresh remove $before >&2
        __pez_fish_refresh load $after >&2
        set -l paths (command pez $lookup -- $changed | string split0)
        if set -q response[1]
            __pez_fish_source_and_emit $phase $paths >&2
        else
            __pez_fish_source_and_emit $phase $paths
        end
        return 0
    end
end
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_fish_returns_script() {
        let script = run_fish();
        assert_eq!(script, fish_script());
        assert!(script.contains("__pez_activate_version"));
        assert!(script.contains("function pez --wraps pez"));
    }
}
