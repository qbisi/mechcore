use std::{env, fs, path::Path, process::Command};

fn git(repo_root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn watch_git_paths(repo_root: &Path) {
    let Some(git_dir_raw) = git(repo_root, &["rev-parse", "--git-dir"]) else {
        return;
    };
    let git_dir = Path::new(&git_dir_raw);
    let git_dir = if git_dir.is_absolute() {
        git_dir.to_path_buf()
    } else {
        repo_root.join(git_dir)
    };
    let head_path = git_dir.join("HEAD");
    println!("cargo:rerun-if-changed={}", head_path.display());
    let index_path = git_dir.join("index");
    if index_path.exists() {
        println!("cargo:rerun-if-changed={}", index_path.display());
    }
    let packed_refs = git_dir.join("packed-refs");
    if packed_refs.exists() {
        println!("cargo:rerun-if-changed={}", packed_refs.display());
    }
    if let Ok(head) = fs::read_to_string(&head_path)
        && let Some(rel_ref) = head.trim().strip_prefix("ref: ")
    {
        let ref_path = git_dir.join(rel_ref.trim());
        if ref_path.exists() {
            println!("cargo:rerun-if-changed={}", ref_path.display());
        }
    }
}

fn resolve_rev(repo_root: &Path) -> String {
    if let Ok(env_rev) = env::var("MECHCORE_GIT_REV") {
        let trimmed = env_rev.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    watch_git_paths(repo_root);
    let Some(sha) = git(repo_root, &["rev-parse", "--short=7", "HEAD"]) else {
        return "unknown".to_owned();
    };
    if sha.is_empty() {
        return "unknown".to_owned();
    }
    let dirty = git(repo_root, &["status", "--porcelain"]).is_some_and(|out| !out.is_empty());
    if dirty { format!("{sha}-dirty") } else { sha }
}

fn main() {
    println!("cargo:rerun-if-env-changed=MECHCORE_GIT_REV");
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_owned());
    let repo_root = Path::new(&manifest_dir).join("../..");
    let version_file = repo_root.join("GAME_VERSION");
    println!("cargo:rerun-if-changed={}", version_file.display());

    let game_build = fs::read_to_string(&version_file)
        .expect("read GAME_VERSION")
        .trim()
        .to_owned();
    let catalog_path = repo_root
        .join("catalogs")
        .join(format!("{game_build}.json"));
    let catalog_path = fs::canonicalize(&catalog_path)
        .unwrap_or_else(|err| panic!("missing catalog {}: {err}", catalog_path.display()));
    println!("cargo:rerun-if-changed={}", catalog_path.display());
    println!(
        "cargo:rustc-env=MECHCORE_CATALOG_PATH={}",
        catalog_path.display()
    );
    let rev = resolve_rev(&repo_root);
    println!("cargo:rustc-env=MECHCORE_GIT_REV={rev}");
    println!("cargo:rustc-env=MECHCORE_VERSION={game_build}-{rev}");
}
