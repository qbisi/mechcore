//! `mechcore pack` namespace: local Pack Store, `.mpack` bundling/inspection,
//! and static source registry management.

use std::fmt::Write as _;
use std::path::Path;

use mechcore_document::CompiledCatalog;
use mechcore_engine::{MechEngine, PackInfo};
use mechcore_modpack::{
    PROFILE_SCHEMA_VERSION, PackKind, PackProfile, ProfileOrigin, StoredProfile,
    pack_profile::{
        clear_active_profile, list_profiles, normalize_stored_entry, read_active_profile,
        remove_profile, resolve_pack_profile, resolve_pack_target, resolve_profile_target_in,
        resolve_stored_profile, save_profile, set_active_profile, store_root,
    },
};
use serde::Serialize;

use crate::cli::{Args, Failure, Format, Outcome, Verdict, emit};
use crate::pack_store::{
    AvailablePack, InstalledPack, SourceStatus, install_pack, list_available, list_installed,
    remove_pack, source_add, source_list, source_remove, source_update,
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

#[derive(Serialize)]
struct PackProfileOutput {
    schema: &'static str,
    profile: StoredProfile,
    pack_info: PackInfo,
    has_assets: bool,
}

#[derive(Serialize)]
struct PackProfilesOutput {
    schema: &'static str,
    store: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    active: Option<String>,
    profiles: Vec<StoredProfile>,
}

#[derive(Serialize)]
struct PackProfileShowOutput {
    schema: &'static str,
    origin: ProfileOrigin,
    base: String,
    overlays: Vec<String>,
    pack_info: PackInfo,
    has_assets: bool,
}

#[derive(Serialize)]
struct PackProfileUseOutput {
    schema: &'static str,
    active: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    previous: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    profile: Option<StoredProfile>,
}

#[derive(Serialize)]
struct PackProfileRemoveOutput {
    schema: &'static str,
    name: String,
    path: String,
    cleared_active: bool,
}

pub(crate) fn run(mut args: Args) -> Outcome {
    let verb =
        args.operand("a pack subcommand: profile, list, inspect, bundle, add, remove, or source")?;
    match verb.as_str() {
        "profile" => run_profile(args),
        "list" => run_list(args),
        "inspect" => run_inspect(args),
        "bundle" => run_bundle(args),
        "add" => run_add(args),
        "remove" => run_remove(args),
        "source" => run_source(args),
        other => Err(Failure::usage(format!(
            "pack has no verb {other:?}; expected profile, list, inspect, bundle, add, remove, or source"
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
    let report = CompiledCatalog::inspect_pack(&resolved).map_err(Failure::refused)?;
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

    let report = CompiledCatalog::bundle_pack_dir(&dir, Path::new(&output_flag), force)
        .map_err(Failure::refused)?;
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

fn run_profile(mut args: Args) -> Outcome {
    let verb = args.operand("a pack profile subcommand: set, list, show, use, or remove")?;
    let store = store_root()?;
    match verb.as_str() {
        "set" => run_profile_set(args, &store),
        "list" => run_profile_list(args, &store),
        "show" => run_profile_show(args, &store),
        "use" => run_profile_use(args, &store),
        "remove" => run_profile_remove(args, &store),
        other => Err(Failure::usage(format!(
            "pack profile has no verb {other:?}; expected set, list, show, use, or remove"
        ))),
    }
}

fn run_profile_set(mut args: Args, store: &Path) -> Outcome {
    let format = args.format()?;
    let force = args.flag("--force")?;
    let base_raw = args
        .value("--base")?
        .ok_or_else(|| Failure::usage("pack profile set requires --base <pack>"))?;
    let overlay_raws = args.values("--overlay")?;
    let name = args.operand("a profile name")?;
    args.finish()?;

    let base = normalize_stored_entry(&base_raw, PackKind::Pack)?;
    let overlays = overlay_raws
        .iter()
        .map(|item| normalize_stored_entry(item, PackKind::Overlay))
        .collect::<Result<Vec<_>, _>>()?;
    let spec = PackProfile {
        schema_version: PROFILE_SCHEMA_VERSION,
        base,
        overlays,
    };

    // Fail-closed validation: resolve and compile the full pack stack before
    // persisting the profile into the store.
    let resolved = resolve_pack_profile(
        Some(store),
        None,
        &spec,
        ProfileOrigin::DirectPack {
            target: name.clone(),
        },
    )?;
    let engine = MechEngine::load_resolved_profile(&resolved)?;
    let pack_info = engine.pack_info();
    let has_assets = engine.has_assets();

    let saved = save_profile(store, &name, &spec, force)?;
    if format == Format::Text {
        println!(
            "saved profile {} -> {} (base={}, overlays={}, fingerprint={})",
            saved.name,
            saved.path.display(),
            saved.base,
            saved.overlays.len(),
            pack_info.fingerprint
        );
    } else {
        emit(
            &PackProfileOutput {
                schema: "mechcore.pack-profile",
                profile: saved,
                pack_info,
                has_assets,
            },
            format,
        )?;
    }
    Ok(Verdict::Yes)
}

fn run_profile_list(mut args: Args, store: &Path) -> Outcome {
    let format = args.format()?;
    args.finish()?;

    let active = read_active_profile(store)?;
    let profiles = list_profiles(store)?;
    if format == Format::Text {
        print!("{}", format_profiles_text(&profiles));
    } else {
        emit(
            &PackProfilesOutput {
                schema: "mechcore.pack-profiles",
                store: store.display().to_string(),
                active,
                profiles,
            },
            format,
        )?;
    }
    Ok(Verdict::Yes)
}

fn run_profile_show(mut args: Args, store: &Path) -> Outcome {
    let format = args.format()?;
    let target = if args.is_empty() {
        None
    } else {
        Some(args.operand("a profile name, profile file, or pack reference")?)
    };
    args.finish()?;

    let resolved = if let Some(t) = target {
        resolve_profile_target_in(Some(store), &t)?
    } else {
        let active_name = read_active_profile(store)?.ok_or_else(|| {
            Failure::usage(
                "no active profile is set; pass <name|file> or run `mechcore pack profile use <name>`",
            )
        })?;
        resolve_stored_profile(store, &active_name)?
    };
    let engine = MechEngine::load_resolved_profile(&resolved)?;
    let pack_info = engine.pack_info();
    let has_assets = engine.has_assets();
    let out = PackProfileShowOutput {
        schema: "mechcore.pack-profile-show",
        origin: resolved.origin,
        base: resolved.base.display().to_string(),
        overlays: resolved
            .overlays
            .iter()
            .map(|p| p.display().to_string())
            .collect(),
        pack_info,
        has_assets,
    };
    if format == Format::Text {
        println!(
            "pack={}@{} compat_build={} fingerprint={} assets={} fsm={}",
            out.pack_info.id,
            out.pack_info.version,
            out.pack_info.compat_build,
            out.pack_info.fingerprint,
            out.has_assets,
            out.pack_info.behavior_machines.len()
        );
        println!("base={}", out.base);
        for (i, ov) in out.overlays.iter().enumerate() {
            println!("overlay[{i}]={ov}");
        }
    } else {
        emit(&out, format)?;
    }
    Ok(Verdict::Yes)
}

fn run_profile_use(mut args: Args, store: &Path) -> Outcome {
    let format = args.format()?;
    let clear = args.flag("--clear")?;
    if clear {
        args.finish()?;
        let previous = clear_active_profile(store)?;
        if format == Format::Text {
            match &previous {
                Some(prev) => println!("cleared active profile (was {prev})"),
                None => println!("no active profile was set"),
            }
        } else {
            emit(
                &PackProfileUseOutput {
                    schema: "mechcore.pack-profile-use",
                    active: None,
                    previous,
                    profile: None,
                },
                format,
            )?;
        }
        return Ok(Verdict::Yes);
    }
    let name = args.operand("a profile name (or --clear)")?;
    args.finish()?;

    let previous = read_active_profile(store)?;
    let profile = set_active_profile(store, &name)?;
    if format == Format::Text {
        println!(
            "active profile set to {} (base={}, overlays={})",
            profile.name,
            profile.base,
            profile.overlays.len()
        );
    } else {
        emit(
            &PackProfileUseOutput {
                schema: "mechcore.pack-profile-use",
                active: Some(profile.name.clone()),
                previous,
                profile: Some(profile),
            },
            format,
        )?;
    }
    Ok(Verdict::Yes)
}

fn run_profile_remove(mut args: Args, store: &Path) -> Outcome {
    let format = args.format()?;
    let name = args.operand("a profile name")?;
    args.finish()?;

    let removed = remove_profile(store, &name)?;
    let out = PackProfileRemoveOutput {
        schema: "mechcore.pack-profile-remove",
        name: removed.name,
        path: removed.path.display().to_string(),
        cleared_active: removed.cleared_active,
    };
    if format == Format::Text {
        let note = if out.cleared_active {
            " (cleared active profile)"
        } else {
            ""
        };
        println!("removed profile {}{note}", out.name);
    } else {
        emit(&out, format)?;
    }
    Ok(Verdict::Yes)
}

fn format_profiles_text(profiles: &[StoredProfile]) -> String {
    if profiles.is_empty() {
        return "no profiles defined\n".to_owned();
    }
    let mut out = String::new();
    for item in profiles {
        let marker = if item.active { "* " } else { "  " };
        let overlays = if item.overlays.is_empty() {
            "-".to_owned()
        } else {
            item.overlays.join(", ")
        };
        let _ = writeln!(
            &mut out,
            "{marker}{}  base={}  overlays={overlays}",
            item.name, item.base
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
