//! `mechcore pack` namespace: local Pack Store, `.mpack` bundling/inspection,
//! and static source registry management.

use std::fmt::Write as _;
use std::path::Path;

use mechcore_document::{PackKind, bundle_pack_dir, inspect_pack};
use serde::Serialize;

use crate::cli::{Args, Failure, Format, Outcome, Verdict, emit};
use crate::pack_store::{
    AvailablePack, InstalledPack, SourceStatus, install_pack, list_available, list_installed,
    remove_pack, resolve_pack_target, source_add, source_list, source_remove, source_update,
    store_root,
};

#[derive(Serialize)]
struct PackListOutput {
    schema: &'static str,
    store: String,
    packs: Vec<InstalledPack>,
}

#[derive(Serialize)]
struct PackAvailableOutput {
    schema: &'static str,
    store: String,
    packs: Vec<AvailablePack>,
}

#[derive(Serialize)]
struct PackInspectOutput {
    schema: &'static str,
    path: String,
    id: String,
    version: String,
    kind: PackKind,
    compat_build: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    extends: Option<String>,
    capabilities: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fingerprint: Option<String>,
    has_data: bool,
    has_compat: bool,
    has_assets: bool,
    file_count: usize,
}

#[derive(Serialize)]
struct PackBundleOutput {
    schema: &'static str,
    output: String,
    id: String,
    version: String,
    kind: PackKind,
    compat_build: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    extends: Option<String>,
    capabilities: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fingerprint: Option<String>,
    sha256: String,
    size_bytes: u64,
    file_count: usize,
}

#[derive(Serialize)]
struct PackInstallOutput {
    schema: &'static str,
    pack: InstalledPack,
}

#[derive(Serialize)]
struct PackRemoveOutput {
    schema: &'static str,
    id: String,
    version: String,
    kind: PackKind,
    path: String,
}

#[derive(Serialize)]
struct PackSourceOutput {
    schema: &'static str,
    source: SourceStatus,
}

#[derive(Serialize)]
struct PackSourcesOutput {
    schema: &'static str,
    store: String,
    sources: Vec<SourceStatus>,
}

#[derive(Serialize)]
struct PackSourceRemoveOutput {
    schema: &'static str,
    name: String,
    url: String,
}

pub(crate) fn run(mut args: Args) -> Outcome {
    let verb = args.operand("a pack subcommand: list, inspect, bundle, add, remove, or source")?;
    match verb.as_str() {
        "list" => run_list(args),
        "inspect" => run_inspect(args),
        "bundle" => run_bundle(args),
        "add" => run_add(args),
        "remove" => run_remove(args),
        "source" => run_source(args),
        other => Err(Failure::usage(format!(
            "pack has no verb {other:?}; expected list, inspect, bundle, add, remove, or source"
        ))),
    }
}

fn run_list(mut args: Args) -> Outcome {
    let format = args.format()?;
    let available = args.flag("--available")?;
    let refresh = args.flag("--refresh")?;
    let source = args.value("--source")?;
    args.finish()?;

    if !available && (refresh || source.is_some()) {
        return Err(Failure::usage(
            "--refresh and --source require --available on `pack list`",
        ));
    }

    let store = store_root()?;
    if available {
        let packs = list_available(&store, source.as_deref(), refresh)?;
        if format == Format::Text {
            print!("{}", format_available_text(&packs));
        } else {
            emit(
                &PackAvailableOutput {
                    schema: "mechcore.pack-available",
                    store: store.display().to_string(),
                    packs,
                },
                format,
            )?;
        }
    } else {
        let packs = list_installed(&store)?;
        if format == Format::Text {
            print!("{}", format_installed_text(&packs));
        } else {
            emit(
                &PackListOutput {
                    schema: "mechcore.pack-list",
                    store: store.display().to_string(),
                    packs,
                },
                format,
            )?;
        }
    }
    Ok(Verdict::Yes)
}

fn run_inspect(mut args: Args) -> Outcome {
    let format = args.format()?;
    let overlay = args.flag("--overlay")?;
    let target = args.operand("a pack directory, .mpack archive, or installed pack reference")?;
    args.finish()?;

    let kind_hint = if overlay {
        PackKind::Overlay
    } else {
        PackKind::Pack
    };
    let resolved = resolve_pack_target(&target, kind_hint)?;
    let report = inspect_pack(&resolved).map_err(Failure::refused)?;
    let out = PackInspectOutput {
        schema: "mechcore.pack-inspect",
        path: resolved.display().to_string(),
        id: report.id,
        version: report.version,
        kind: report.kind,
        compat_build: report.compat_build,
        extends: report.extends,
        capabilities: report.capabilities,
        fingerprint: report.fingerprint,
        has_data: report.has_data,
        has_compat: report.has_compat,
        has_assets: report.has_assets,
        file_count: report.file_count,
    };
    if format == Format::Text {
        println!(
            "{}@{} ({:?}) compat_build={} fingerprint={} files={}",
            out.id,
            out.version,
            out.kind,
            out.compat_build,
            out.fingerprint.as_deref().unwrap_or("-"),
            out.file_count
        );
    } else {
        emit(&out, format)?;
    }
    Ok(Verdict::Yes)
}

fn run_bundle(mut args: Args) -> Outcome {
    let format = args.format()?;
    let force = args.flag("--force")?;
    let output_flag = match (args.value("-o")?, args.value("--output")?) {
        (Some(_), Some(_)) => {
            return Err(Failure::usage("specify only one of -o or --output"));
        }
        (Some(path), None) | (None, Some(path)) => path,
        (None, None) => {
            return Err(Failure::usage(
                "pack bundle requires -o <out.mpack> (or --output <out.mpack>)",
            ));
        }
    };
    let dir = args.path("a pack directory")?;
    args.finish()?;

    let report = bundle_pack_dir(&dir, Path::new(&output_flag), force).map_err(Failure::refused)?;
    let out = PackBundleOutput {
        schema: "mechcore.pack-bundle",
        output: report.output.display().to_string(),
        id: report.id,
        version: report.version,
        kind: report.kind,
        compat_build: report.compat_build,
        extends: report.extends,
        capabilities: report.capabilities,
        fingerprint: report.fingerprint,
        sha256: report.sha256,
        size_bytes: report.size_bytes,
        file_count: report.file_count,
    };
    if format == Format::Text {
        println!(
            "bundled {}@{} -> {} ({} bytes, sha256={}, fingerprint={})",
            out.id,
            out.version,
            out.output,
            out.size_bytes,
            out.sha256,
            out.fingerprint.as_deref().unwrap_or("-")
        );
    } else {
        emit(&out, format)?;
    }
    Ok(Verdict::Yes)
}

fn run_add(mut args: Args) -> Outcome {
    let format = args.format()?;
    let force = args.flag("--force")?;
    let source = args.value("--source")?;
    let sha256 = args.value("--sha256")?;
    let target = args.operand("a pack directory, .mpack archive, URL, or <id>[@<version>]")?;
    args.finish()?;

    let store = store_root()?;
    let installed = install_pack(&store, &target, source.as_deref(), sha256.as_deref(), force)?;
    if format == Format::Text {
        println!(
            "installed {}@{} ({:?}) -> {}",
            installed.id,
            installed.version,
            installed.kind,
            installed.path.display()
        );
    } else {
        emit(
            &PackInstallOutput {
                schema: "mechcore.pack-install",
                pack: installed,
            },
            format,
        )?;
    }
    Ok(Verdict::Yes)
}

fn run_remove(mut args: Args) -> Outcome {
    let format = args.format()?;
    let overlay = args.flag("--overlay")?;
    let target = args.operand("an installed pack <id>[@<version>]")?;
    args.finish()?;

    let store = store_root()?;
    let removed = remove_pack(&store, &target, overlay)?;
    let out = PackRemoveOutput {
        schema: "mechcore.pack-remove",
        id: removed.id,
        version: removed.version,
        kind: removed.kind,
        path: removed.path.display().to_string(),
    };
    if format == Format::Text {
        println!("removed {}@{} ({:?})", out.id, out.version, out.kind);
    } else {
        emit(&out, format)?;
    }
    Ok(Verdict::Yes)
}

fn run_source(mut args: Args) -> Outcome {
    let verb = args.operand("a pack source subcommand: add, list, update, or remove")?;
    let store = store_root()?;
    match verb.as_str() {
        "add" => {
            let format = args.format()?;
            let no_fetch = args.flag("--no-fetch")?;
            let name = args.operand("a source name")?;
            let url = args.operand("a source index.json URL")?;
            args.finish()?;

            let status = source_add(&store, &name, &url, !no_fetch)?;
            if format == Format::Text {
                println!(
                    "added source {} ({}) cached={}",
                    status.name, status.url, status.cached
                );
            } else {
                emit(
                    &PackSourceOutput {
                        schema: "mechcore.pack-source",
                        source: status,
                    },
                    format,
                )?;
            }
            Ok(Verdict::Yes)
        }
        "list" => {
            let format = args.format()?;
            args.finish()?;

            let sources = source_list(&store)?;
            if format == Format::Text {
                print!("{}", format_sources_text(&sources));
            } else {
                emit(
                    &PackSourcesOutput {
                        schema: "mechcore.pack-sources",
                        store: store.display().to_string(),
                        sources,
                    },
                    format,
                )?;
            }
            Ok(Verdict::Yes)
        }
        "update" => {
            let format = args.format()?;
            let name = if args.is_empty() {
                None
            } else {
                Some(args.operand("a source name")?)
            };
            args.finish()?;

            let sources = source_update(&store, name.as_deref())?;
            if format == Format::Text {
                print!("{}", format_sources_text(&sources));
            } else {
                emit(
                    &PackSourcesOutput {
                        schema: "mechcore.pack-sources",
                        store: store.display().to_string(),
                        sources,
                    },
                    format,
                )?;
            }
            Ok(Verdict::Yes)
        }
        "remove" => {
            let format = args.format()?;
            let name = args.operand("a source name")?;
            args.finish()?;

            let removed = source_remove(&store, &name)?;
            let out = PackSourceRemoveOutput {
                schema: "mechcore.pack-source-remove",
                name: removed.name,
                url: removed.url,
            };
            if format == Format::Text {
                println!("removed source {} ({})", out.name, out.url);
            } else {
                emit(&out, format)?;
            }
            Ok(Verdict::Yes)
        }
        other => Err(Failure::usage(format!(
            "pack source has no verb {other:?}; expected add, list, update, or remove"
        ))),
    }
}

fn format_installed_text(packs: &[InstalledPack]) -> String {
    if packs.is_empty() {
        return "no packs installed\n".to_owned();
    }
    let mut out = String::new();
    for item in packs {
        let _ = writeln!(
            &mut out,
            "{}@{}  {:?}  fingerprint={}  source={}",
            item.id,
            item.version,
            item.kind,
            item.fingerprint.as_deref().unwrap_or("-"),
            item.source
        );
    }
    out
}

fn format_available_text(packs: &[AvailablePack]) -> String {
    if packs.is_empty() {
        return "no packs available in configured sources\n".to_owned();
    }
    let mut out = String::new();
    for item in packs {
        let marker = if item.installed { " [installed]" } else { "" };
        let _ = writeln!(
            &mut out,
            "{}/{}@{}  {:?}  fingerprint={}{marker}",
            item.source,
            item.id,
            item.version,
            item.kind,
            item.fingerprint.as_deref().unwrap_or("-"),
        );
    }
    out
}

fn format_sources_text(sources: &[SourceStatus]) -> String {
    if sources.is_empty() {
        return "no pack sources configured\n".to_owned();
    }
    let mut out = String::new();
    for src in sources {
        let count = src
            .pack_count
            .map_or_else(|| "uncached".to_owned(), |n| format!("{n} packs"));
        let _ = writeln!(&mut out, "{}  {}  ({count})", src.name, src.url);
    }
    out
}
