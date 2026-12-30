//! `help [topic]`, `guide [topic] [--json]` and `capabilities [--json]`.

use std::process::ExitCode;

use scene_filter_blood::TrustMode;
use scene_server::help::{self, Help};

use crate::common::usage;

pub(crate) fn help(args: Vec<String>) -> ExitCode {
    let mut args = args.into_iter();
    let Some(name) = args.next() else {
        print!("{}", help::index());
        return ExitCode::SUCCESS;
    };
    if let Some(extra) = args.next() {
        return usage(format!("unexpected argument `{extra}`"));
    }
    match help::topic(&name) {
        Ok(Help::Text(text)) => print!("{}", text.trim_end().to_owned() + "\n"),
        Ok(Help::Commands) => crate::print_help(),
        Err(message) => return usage(message),
    }
    ExitCode::SUCCESS
}

pub(crate) fn guide(args: Vec<String>) -> ExitCode {
    let mut topic = String::new();
    let mut as_json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => as_json = true,
            flag if flag.starts_with('-') => return usage(format!("unknown option `{flag}`")),
            _ => {
                if !topic.is_empty() {
                    return usage(format!("unexpected argument `{arg}`"));
                }
                topic = arg;
            }
        }
    }
    if as_json {
        match scene_server::guide::render_json(&topic) {
            Ok(val) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string())
                );
                ExitCode::SUCCESS
            }
            Err(err) => usage(err),
        }
    } else {
        match scene_server::guide::render(&topic) {
            Ok(text) => {
                print!("{}", text.trim_end().to_owned() + "\n");
                ExitCode::SUCCESS
            }
            Err(err) => usage(err),
        }
    }
}

pub(crate) fn capabilities(args: Vec<String>) -> ExitCode {
    let mut as_json = false;
    let mut trust = TrustMode::Untrusted;
    for arg in args {
        match arg.as_str() {
            "--json" => as_json = true,
            "--trust-filters" => trust = TrustMode::Trusted,
            other => return usage(format!("unknown option `{other}`")),
        }
    }
    if as_json {
        let val = scene_server::capabilities::report(trust);
        println!(
            "{}",
            serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string())
        );
    } else {
        print!("{}", scene_server::capabilities::summary_text(trust));
    }
    ExitCode::SUCCESS
}
