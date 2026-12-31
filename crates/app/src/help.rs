//! The command line in the language of the screen. clap holds the English; the
//! other language is looked up by it, as `help.<English>`.
use crate::view;
use clap::builder::StyledStr;
use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{Arg, ArgAction, Command, CommandFactory};
use healix_core::Lang;
use healix_core::i18n::screen;

fn say(s: &StyledStr) -> String {
    screen().word("help", &s.to_string())
}

/// `command` as it is shown here. In English it is left as it is.
pub fn localized(command: Command) -> Command {
    if screen() == Lang::En {
        return command;
    }
    let mut command = command;
    // Adds `help`, `--help` and `--version`, so that they can be worded too.
    command.build();
    level(command)
}

fn level(c: Command) -> Command {
    let about = c.get_about().map(say);
    let long = c.get_long_about().map(say);
    let after = c.get_after_help().map(say);
    let aliases: Vec<&str> = c.get_visible_aliases().collect();
    let about = about.map(|a| match aliases.is_empty() {
        true => a,
        false => format!("{a} [{}: {}]", view::t("said.aliases"), aliases.join(", ")),
    });
    let names: Vec<String> = c.get_subcommands().map(|s| s.get_name().to_string()).collect();
    let template = format!(
        "{{before-help}}{{about-with-newline}}\n{}: {{usage}}\n\n{{all-args}}{{after-help}}",
        view::t("said.usage")
    );
    let mut c = c.help_template(template).subcommand_help_heading(view::t("said.commands")).mut_args(argument);
    if let Some(a) = about {
        c = c.about(a);
    }
    if let Some(a) = long {
        c = c.long_about(a);
    }
    if let Some(a) = after {
        c = c.after_help(a);
    }
    for n in names {
        c = c.mut_subcommand(n, |s| {
            let hidden: Vec<String> = s.get_visible_aliases().map(String::from).collect();
            let s = level(s);
            // They are named in the description, in our words.
            hidden.into_iter().fold(s.visible_alias(None::<&str>), |s, a| s.alias(a))
        });
    }
    c
}

fn argument(a: Arg) -> Arg {
    let heading = view::t(if a.is_positional() { "said.arguments" } else { "said.options" });
    let mut help = a.get_help().map(say).unwrap_or_default();
    let takes = a.get_action().takes_values();
    let mut more = vec![];
    let values: Vec<String> = a.get_possible_values().iter().map(|v| v.get_name().to_string()).collect();
    if takes && !values.is_empty() {
        more.push(format!("[{}: {}]", view::t("said.values"), values.join(", ")));
    }
    let defaults: Vec<_> = a.get_default_values().iter().map(|v| v.to_string_lossy()).collect();
    if takes && !defaults.is_empty() {
        more.push(format!("[{}: {}]", view::t("said.default"), defaults.join(", ")));
    }
    if !more.is_empty() {
        help = format!("{help} {}", more.join(" ")).trim().to_string();
    }
    let long = a.get_long_help().map(say);
    let a = a.help_heading(heading).hide_default_value(true).hide_possible_values(true);
    let a = if help.is_empty() { a } else { a.help(help) };
    match long {
        Some(l) if !matches!(a.get_action(), ArgAction::Help) => a.long_help(l),
        _ => a,
    }
}

/// Two parts of a command line that do not go together.
pub fn conflict(c: &Command, (option, other): crate::cli::Conflict) -> clap::Error {
    let mut e = clap::Error::new(ErrorKind::ArgumentConflict).with_cmd(c);
    e.insert(ContextKind::InvalidArg, ContextValue::String(option.into()));
    e.insert(ContextKind::PriorArg, ContextValue::String(other));
    e
}

/// For a prompt that was given without a command, as other agents take it.
pub fn hint(e: &mut clap::Error, args: &[std::ffi::OsString]) -> Option<String> {
    if e.kind() != ErrorKind::InvalidSubcommand {
        return None;
    }
    // Of a command that exists, a part is unknown.
    let known = crate::cli::Cli::command().ignore_errors(true).try_get_matches_from(args);
    if known.is_ok_and(|m| m.subcommand_name().is_some()) {
        return None;
    }
    // A familiar command in the wrong place is not a prompt or a typo.
    let program = healix_core::brand::BIN_NAME;
    if let Some(ContextValue::String(word)) = e.get(ContextKind::InvalidSubcommand) {
        let target = match word.as_str() {
            "cost" => Some("usage"),
            "sessions" => Some("session list"),
            "models" => Some("model list"),
            "permissions" => {
                e.remove(ContextKind::SuggestedSubcommand);
                return Some(view::t("err.cli.permissions"));
            }
            _ => None,
        };
        if let Some(target) = target {
            e.remove(ContextKind::SuggestedSubcommand);
            return Some(format!("{} `{program} {target}`", view::t("activity.try")));
        }
    }
    e.get(ContextKind::SuggestedSubcommand).is_none().then(|| view::tf("err.cli.prompt", &[("program", program)]))
}

// Keep validation in clap. A range violation can have a string source
// instead of ParseIntError, so use the option that failed, not English text.
fn value_reason(arg: &str, source: &(dyn std::error::Error + 'static)) -> String {
    let max = match arg.split_whitespace().next() {
        Some("--host") => return view::t("err.cli.ip"),
        Some("--port" | "--status") => u64::from(u16::MAX),
        Some("--attempts" | "--max-steps" | "--failures" | "--retries") => u64::from(u32::MAX),
        _ if source.is::<std::num::ParseIntError>() => u64::MAX,
        _ => return source.to_string(),
    };
    view::tf("err.cli.integer", &[("max", &max.to_string())])
}

/// What was wrong with a command line, or nothing for what clap says well
/// enough by itself (help and version).
pub fn refusal(e: &clap::Error) -> Option<String> {
    if screen() == Lang::En || !e.use_stderr() {
        return None;
    }
    let get = |k: ContextKind| match e.get(k) {
        Some(ContextValue::String(s)) => s.clone(),
        Some(ContextValue::Strings(s)) => s.join(", "),
        Some(v) => v.to_string(),
        None => String::new(),
    };
    let (arg, value) = (get(ContextKind::InvalidArg), get(ContextKind::InvalidValue));
    let key = match e.kind() {
        ErrorKind::UnknownArgument => "err.cli.unknown_argument",
        ErrorKind::InvalidSubcommand => "err.cli.unknown_command",
        ErrorKind::MissingRequiredArgument => "err.cli.missing",
        ErrorKind::MissingSubcommand => "err.cli.missing_command",
        ErrorKind::ArgumentConflict if get(ContextKind::PriorArg) == arg => "err.cli.twice",
        ErrorKind::ArgumentConflict => "err.cli.conflict",
        ErrorKind::InvalidValue if value.is_empty() => "err.cli.no_value",
        ErrorKind::InvalidValue | ErrorKind::ValueValidation => "err.cli.value",
        ErrorKind::TooManyValues | ErrorKind::TooFewValues | ErrorKind::WrongNumberOfValues => "err.cli.count",
        ErrorKind::NoEquals => "err.cli.equals",
        _ => return None,
    };
    let command = get(ContextKind::InvalidSubcommand);
    let other = get(ContextKind::PriorArg);
    let why = std::error::Error::source(e)
        .map(|s| {
            let why = if e.kind() == ErrorKind::ValueValidation { value_reason(&arg, s) } else { s.to_string() };
            format!(": {why}")
        })
        .unwrap_or_default();
    let mut out =
        view::tf(key, &[("arg", &arg), ("value", &value), ("command", &command), ("other", &other), ("why", &why)]);
    let valid = get(ContextKind::ValidValue);
    if !valid.is_empty() {
        out.push_str(&format!("\n  [{}: {valid}]", view::t("said.values")));
    }
    let similar = [ContextKind::SuggestedArg, ContextKind::SuggestedSubcommand, ContextKind::SuggestedValue]
        .map(&get)
        .into_iter()
        .find(|s| !s.is_empty());
    if let Some(s) = similar {
        out.push_str(&format!("\n  {}", view::tf("err.cli.similar", &[("name", &s)])));
    }
    if let Some(ContextValue::StyledStr(u)) = e.get(ContextKind::Usage) {
        let u = u.to_string().replace("[OPTIONS]", &format!("[{}]", view::t("said.options")));
        // Keep literal command names distinct from translated placeholders.
        let usage = u.trim_start_matches("Usage:").trim();
        let end = usage.find(['[', '<']).into_iter().chain(usage.find(" -")).min().unwrap_or(usage.len());
        let command = usage[..end].trim_end();
        let rest = &usage[command.len()..];
        out.push_str(&format!("\n\n{}: `{command}`{rest}", view::t("said.usage")));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Cli, Slash};

    fn texts(c: &Command, out: &mut Vec<String>) {
        let own = [c.get_about(), c.get_long_about(), c.get_after_help()];
        let args = c.get_arguments().flat_map(|a| [a.get_help(), a.get_long_help()]);
        out.extend(own.into_iter().chain(args).flatten().map(|s| s.to_string()));
        c.get_subcommands().for_each(|s| texts(s, out));
    }

    #[test]
    fn every_help_text_of_the_command_line_has_a_translation() {
        let mut all = vec![];
        for mut c in [Cli::command(), Slash::command()] {
            c.build();
            texts(&c, &mut all);
        }
        all.retain(|s| Lang::Ko.word("help", s) == *s);
        all.sort();
        all.dedup();
        assert!(all.is_empty(), "add `help.<text>` to both locales for:\n{}", all.join("\n----\n"));
    }
}
