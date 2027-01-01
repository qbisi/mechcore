//! `mechcore pack` namespace: single-environment package management
//! (`add`, `remove`, `update`, `list [--tree]`, `inspect`).

use std::fmt::Write as _;

use serde::Serialize;

use crate::cli::{Args, Failure, Format, Outcome, PackSpec, Verdict, emit};
use crate::pack_env::{
    AddReport, InspectReport, ListReport, PackTreeNode, RemoveReport, UpdateReport, add_pack,
    inspect_target, list_packs, pack_home, remove_pack, update_packs,
};

#[derive(Serialize)]
struct PackAddOutput {
    schema: &'static str,
    #[serde(flatten)]
    report: AddReport,
}

#[derive(Serialize)]
struct PackRemoveOutput {
    schema: &'static str,
    #[serde(flatten)]
    report: RemoveReport,
}

#[derive(Serialize)]
struct PackUpdateOutput {
    schema: &'static str,
    #[serde(flatten)]
    report: UpdateReport,
}

#[derive(Serialize)]
struct PackListOutput {
    schema: &'static str,
    #[serde(flatten)]
    report: ListReport,
}

#[derive(Serialize)]
struct PackInspectOutput {
    schema: &'static str,
    #[serde(flatten)]
    report: InspectReport,
}

pub(crate) fn run(mut args: Args, pack_spec: &PackSpec) -> Outcome {
    pack_spec.reject_on_pack_command()?;
    let verb = args.operand("a pack subcommand: add, remove, update, list, or inspect")?;
    match verb.as_str() {
        "add" => run_add(args),
        "remove" => run_remove(args),
        "update" => run_update(args),
        "list" => run_list(args),
        "inspect" => run_inspect(args),
        other => Err(Failure::usage(format!(
            "pack has no verb {other:?}; expected add, remove, update, list, or inspect"
        ))),
    }
}

fn run_add(mut args: Args) -> Outcome {
    let format = args.format()?;
    let target = args.operand("a github: reference, local directory, or local .zip[#subdir]")?;
    args.finish()?;

    let home = pack_home()?;
    let report = add_pack(&home, &target)?;
    if format == Format::Text {
        println!("{} {} ({})", report.action, report.id, report.source);
    } else {
        emit(
            &PackAddOutput {
                schema: "mechcore.pack-add",
                report,
            },
            format,
        )?;
    }
    Ok(Verdict::Yes)
}

fn run_remove(mut args: Args) -> Outcome {
    let format = args.format()?;
    let id = args.operand("an installed root package id")?;
    args.finish()?;

    let home = pack_home()?;
    let report = remove_pack(&home, &id)?;
    if format == Format::Text {
        if report.status == "demoted" {
            println!(
                "demoted {} to dependency (still required by: {})",
                report.id,
                report.dependents.join(", ")
            );
        } else {
            println!("removed {}", report.id);
        }
    } else {
        emit(
            &PackRemoveOutput {
                schema: "mechcore.pack-remove",
                report,
            },
            format,
        )?;
    }
    Ok(Verdict::Yes)
}

fn run_update(mut args: Args) -> Outcome {
    let format = args.format()?;
    let target = if args.is_empty() {
        None
    } else {
        Some(args.operand("an installed remote package id")?)
    };
    args.finish()?;

    let home = pack_home()?;
    let report = update_packs(&home, target.as_deref())?;
    if format == Format::Text {
        for (source, pin) in &report.updated_sources {
            println!("{source} {}", pin.rev);
        }
        if !report.affected_packages.is_empty() {
            println!("affected: {}", report.affected_packages.join(", "));
        }
    } else {
        emit(
            &PackUpdateOutput {
                schema: "mechcore.pack-update",
                report,
            },
            format,
        )?;
    }
    Ok(Verdict::Yes)
}

fn run_list(mut args: Args) -> Outcome {
    let format = args.format()?;
    let tree = args.flag("--tree")?;
    args.finish()?;

    let home = pack_home()?;
    let report = list_packs(&home, tree)?;
    if format == Format::Text {
        print!("{}", format_list_text(&report));
    } else {
        emit(
            &PackListOutput {
                schema: "mechcore.pack-list",
                report,
            },
            format,
        )?;
    }
    Ok(Verdict::Yes)
}

fn run_inspect(mut args: Args) -> Outcome {
    let format = args.format()?;
    let target =
        args.operand("an installed package id, local directory, .zip[#subdir], or github: ref")?;
    args.finish()?;

    let home = pack_home()?;
    let report = inspect_target(&home, &target)?;
    if format == Format::Text {
        let modes = if report.modes.is_empty() {
            "-".to_owned()
        } else {
            report.modes.join(",")
        };
        println!(
            "{} (schema={}) source={} compat_build={} modes={} fingerprint={} files={}",
            report.id,
            report.schema_version,
            report.source,
            report.compat_build.as_deref().unwrap_or("-"),
            modes,
            report.fingerprint.as_deref().unwrap_or("-"),
            report.file_count
        );
    } else {
        emit(
            &PackInspectOutput {
                schema: "mechcore.pack-inspect",
                report,
            },
            format,
        )?;
    }
    Ok(Verdict::Yes)
}

fn format_list_text(report: &ListReport) -> String {
    if report.packs.is_empty() {
        return "no packs installed\n".to_owned();
    }
    let mut out = String::new();
    if let Some(tree) = &report.tree {
        for root in tree {
            render_tree_node(root, "", true, true, &mut out);
        }
        return out;
    }
    for item in &report.packs {
        let rev = item
            .rev
            .as_deref()
            .map_or_else(|| "-".to_owned(), |r| r[..r.len().min(12)].to_owned());
        let _ = writeln!(
            &mut out,
            "{}  {}  {}  rev={rev}",
            item.id, item.role, item.source
        );
    }
    out
}

fn render_tree_node(
    node: &PackTreeNode,
    prefix: &str,
    is_root: bool,
    is_last: bool,
    out: &mut String,
) {
    let branch = if is_root {
        ""
    } else if is_last {
        "└── "
    } else {
        "├── "
    };
    let shared = if node.shared { " (*)" } else { "" };
    let rev = node
        .rev
        .as_deref()
        .map_or(String::new(), |r| format!(" @{}", &r[..r.len().min(12)]));
    let _ = writeln!(
        out,
        "{prefix}{branch}{} [{}] ({}{rev}){shared}",
        node.id, node.role, node.source
    );
    let child_prefix = if is_root {
        String::new()
    } else if is_last {
        format!("{prefix}    ")
    } else {
        format!("{prefix}│   ")
    };
    for (idx, child) in node.dependencies.iter().enumerate() {
        let last = idx + 1 == node.dependencies.len();
        render_tree_node(child, &child_prefix, false, last, out);
    }
}
