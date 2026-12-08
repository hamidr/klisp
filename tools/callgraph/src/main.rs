//! Call-graph analyzer behind `scripts/callgraph-gate.sh` (ADR-032).
//!
//! Usage:
//! - `klisp-callgraph --crate NAME... [--crate-src NAME=DIR...] --cycles OUT --indirect OUT --address-taken OUT IR.ll...`
//! - `klisp-callgraph check-cycles BASELINE CURRENT_CYCLES`
//! - `klisp-callgraph update-cycles BASELINE CURRENT_CYCLES`
//!
//! Merges the functions of every IR module by demangled name. A function's
//! edges are its direct calls, the functions a `__rust_try` call runs, and
//! every function it hands out a pointer to (directly, or through a vtable
//! or other global it references), since upstream code may call those.
//! Then it writes, for names that mention a gated crate:
//! - `--cycles`: cycles of those edges, one `<key>\t<member>` line per member;
//! - `--indirect`: indirect call sites, one `<caller>\t<site>\t<calls>` line
//!   per gated caller and each function with indirect calls it reaches
//!   through ungated code, itself included;
//! - `--address-taken`: the targets an upstream indirect call the IR does
//!   not show can reach: `address\t<name>` for a function whose address is
//!   written anywhere but a direct call (vtables, stores, arguments), and
//!   `dyn-impl\t<name>` for a method of a public gated trait, whose vtable
//!   may be built downstream.

mod classify;
mod graph;
mod ir;
mod report;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::process::ExitCode;

use classify::CycleClass;
use graph::CallGraph;

#[derive(Debug, Default)]
struct Options {
    crates: Vec<String>,
    crate_srcs: Vec<(String, String)>,
    cycles: String,
    indirect: String,
    address_taken: String,
    modules: Vec<String>,
}

const USAGE: &str = "usage: klisp-callgraph --crate NAME... [--crate-src NAME=DIR...] --cycles OUT --indirect OUT --address-taken OUT IR.ll... | check-cycles BASELINE CURRENT | update-cycles BASELINE CURRENT";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("check-cycles") => run_check_cycles(&args[1..]),
        Some("update-cycles") => run_update_cycles(&args[1..]),
        _ => match run(args.into_iter()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("klisp-callgraph: {error}");
                ExitCode::from(2)
            }
        },
    }
}

fn run_check_cycles(args: &[String]) -> ExitCode {
    if args.len() != 2 {
        eprintln!("klisp-callgraph: {USAGE}");
        return ExitCode::from(2);
    }
    let (baseline_path, current_path) = (&args[0], &args[1]);
    let baseline_text = match std::fs::read_to_string(baseline_path) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("klisp-callgraph: {baseline_path}: {error}");
            return ExitCode::from(2);
        }
    };
    let current_text = match std::fs::read_to_string(current_path) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("klisp-callgraph: {current_path}: {error}");
            return ExitCode::from(2);
        }
    };
    let current = match classify::parse_current_cycles(&current_text) {
        Ok(cycles) => cycles,
        Err(error) => {
            eprintln!("klisp-callgraph: {current_path}: {error}");
            return ExitCode::from(2);
        }
    };
    let baseline = match classify::parse_baseline(&baseline_text) {
        Ok(base) => base,
        Err(errors) => {
            for error in errors {
                println!("callgraph: invalid baseline {baseline_path}: {error}");
            }
            return ExitCode::from(1);
        }
    };
    let report = classify::check_cycles(&baseline, &current);
    let drop_glue = report.counts[&CycleClass::DropGlue];
    let std_log = report.counts[&CycleClass::StdLog];
    let to_remove = report.counts[&CycleClass::ToRemove];
    let unclassified = report.unclassified.len();
    println!(
        "callgraph-classes: {} cycles (drop-glue: {drop_glue}, std-log: {std_log}, to-remove: {to_remove}, unclassified: {unclassified}; {} member lines)",
        report.total_cycles, report.total_members
    );
    for class in CycleClass::ALL {
        let count = report.counts[&class];
        if count > 0 || baseline.headers.contains_key(&class) {
            let detail = baseline
                .headers
                .get(&class)
                .map(String::as_str)
                .unwrap_or("(none)");
            println!(
                "callgraph: class {} ({count} cycles) -> {detail}",
                class.as_str()
            );
        }
    }
    for (key, members) in &report.unclassified {
        println!(
            "callgraph: unclassified cycle: {key} ({} members)",
            members.len()
        );
        for member in members {
            println!("+ {key}\t{member}");
        }
    }
    for (key, count) in &report.to_remove_cycles {
        println!("callgraph: forbidden to-remove cycle: {key} ({count} members)");
    }
    for (class, key, member) in &report.new_members {
        println!(
            "callgraph: new member in {} cycle {key}: {member}",
            class.as_str()
        );
    }
    for (class, key, member) in &report.stale_members {
        println!(
            "callgraph: stale member in {} cycle {key}: {member}",
            class.as_str()
        );
    }
    for (class, key, count) in &report.stale_cycles {
        println!(
            "callgraph: stale {} cycle: {key} ({count} members)",
            class.as_str()
        );
    }
    if report.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn run_update_cycles(args: &[String]) -> ExitCode {
    if args.len() != 2 {
        eprintln!("klisp-callgraph: {USAGE}");
        return ExitCode::from(2);
    }
    let (baseline_path, current_path) = (&args[0], &args[1]);
    let current_text = match std::fs::read_to_string(current_path) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("klisp-callgraph: {current_path}: {error}");
            return ExitCode::from(2);
        }
    };
    let current = match classify::parse_current_cycles(&current_text) {
        Ok(cycles) => cycles,
        Err(error) => {
            eprintln!("klisp-callgraph: {current_path}: {error}");
            return ExitCode::from(2);
        }
    };
    let existing = match std::fs::read_to_string(baseline_path) {
        Ok(text) => match classify::parse_existing_for_update(&text) {
            Ok(base) => Some(base),
            Err(errors) => {
                for error in errors {
                    eprintln!("klisp-callgraph: {baseline_path}: {error}");
                }
                return ExitCode::from(2);
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            eprintln!("klisp-callgraph: {baseline_path}: {error}");
            return ExitCode::from(2);
        }
    };
    let (updated, unclassified) = classify::update_baseline(existing.as_ref(), &current);
    if let Err(error) = std::fs::write(baseline_path, updated) {
        eprintln!("klisp-callgraph: {baseline_path}: {error}");
        return ExitCode::from(2);
    }
    if unclassified > 0 {
        println!(
            "callgraph: WARNING: {unclassified} new cycle(s) marked UNCLASSIFIED in {baseline_path}; classify each as drop-glue, std-log, or to-remove"
        );
    }
    ExitCode::SUCCESS
}

fn run(args: impl Iterator<Item = String>) -> Result<(), String> {
    let options = options(args)?;
    let mut pub_traits: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (krate, dir) in &options.crate_srcs {
        let found = report::pub_traits_in_dir(Path::new(dir))?;
        pub_traits.entry(krate.clone()).or_default().extend(found);
    }
    let mut graph = CallGraph::default();
    let mut function_symbols = BTreeSet::new();
    let mut references = BTreeSet::new();
    for path in &options.modules {
        let file = File::open(path).map_err(|error| format!("{path}: {error}"))?;
        let module = ir::parse(BufReader::new(file)).map_err(|error| format!("{path}: {error}"))?;
        for function in &module.functions {
            let callees: Vec<String> = function
                .callees
                .iter()
                .chain(&module.reference_targets(function))
                .map(|c| report::normalized_name(c))
                .collect();
            graph.add_function(
                &report::normalized_name(&function.symbol),
                callees.iter().map(String::as_str),
                function.indirect_calls,
            );
        }
        function_symbols.extend(module.function_symbols);
        references.extend(module.references);
    }
    let gated = |name: &str| report::mentions_crate(name, &options.crates);
    let cycles: Vec<Vec<&str>> = graph
        .cycles()
        .into_iter()
        .filter(|members| members.iter().any(|member| gated(member)))
        .collect();
    let indirect: Vec<String> = graph
        .indirect_sites(gated)
        .into_iter()
        .map(|(caller, site, calls)| format!("{caller}\t{site}\t{calls}"))
        .collect();
    let address_taken: BTreeSet<String> = references
        .intersection(&function_symbols)
        .map(|symbol| report::normalized_name(symbol))
        .filter(|name| gated(name.as_str()))
        .map(|name| format!("address\t{name}"))
        .chain(
            function_symbols
                .iter()
                .map(|symbol| report::normalized_name(symbol))
                .filter(|name| {
                    report::implements_public_gated_trait(name, &options.crates, &pub_traits)
                })
                .map(|name| format!("dyn-impl\t{name}")),
        )
        .collect();
    write_lines(
        &options.cycles,
        &report::cycle_lines(&cycles, &options.crates),
    )?;
    write_lines(&options.indirect, &indirect)?;
    write_lines(
        &options.address_taken,
        &address_taken.into_iter().collect::<Vec<_>>(),
    )
}

fn options(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options::default();
    while let Some(arg) = args.next() {
        let value = |args: &mut dyn Iterator<Item = String>| {
            args.next().ok_or(format!("{arg} needs a value"))
        };
        match arg.as_str() {
            "--crate" => options.crates.push(value(&mut args)?),
            "--crate-src" => {
                let raw = value(&mut args)?;
                let Some((krate, dir)) = raw.split_once('=') else {
                    return Err(format!("--crate-src expects NAME=DIR, got {raw}"));
                };
                options
                    .crate_srcs
                    .push((krate.to_string(), dir.to_string()));
            }
            "--cycles" => options.cycles = value(&mut args)?,
            "--indirect" => options.indirect = value(&mut args)?,
            "--address-taken" => options.address_taken = value(&mut args)?,
            flag if flag.starts_with("--") => return Err(format!("unknown flag {flag}")),
            _ => options.modules.push(arg),
        }
    }
    if options.crates.is_empty()
        || options.cycles.is_empty()
        || options.indirect.is_empty()
        || options.address_taken.is_empty()
        || options.modules.is_empty()
    {
        return Err(USAGE.to_string());
    }
    Ok(options)
}

fn write_lines(path: &str, lines: &[impl AsRef<str>]) -> Result<(), String> {
    let text: String = lines
        .iter()
        .map(|line| format!("{}\n", line.as_ref()))
        .collect();
    std::fs::write(path, text).map_err(|error| format!("{path}: {error}"))
}
