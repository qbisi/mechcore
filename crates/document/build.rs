use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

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

fn git_path(repo_root: &Path, rel: &str) -> Option<PathBuf> {
    let raw = git(repo_root, &["rev-parse", "--git-path", rel])?;
    if raw.is_empty() {
        return None;
    }
    let path = PathBuf::from(raw);
    Some(if path.is_absolute() {
        path
    } else {
        repo_root.join(path)
    })
}

fn watch_git_paths(repo_root: &Path) {
    let Some(head_path) = git_path(repo_root, "HEAD") else {
        return;
    };
    println!("cargo:rerun-if-changed={}", head_path.display());
    if let Some(packed_refs) = git_path(repo_root, "packed-refs")
        && packed_refs.exists()
    {
        println!("cargo:rerun-if-changed={}", packed_refs.display());
    }
    if let Ok(head) = fs::read_to_string(&head_path)
        && let Some(rel_ref) = head.trim().strip_prefix("ref: ")
        && let Some(ref_path) = git_path(repo_root, rel_ref.trim())
        && ref_path.exists()
    {
        println!("cargo:rerun-if-changed={}", ref_path.display());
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
    match git(repo_root, &["rev-parse", "--short=7", "HEAD"]) {
        Some(sha) if !sha.is_empty() => sha,
        _ => "unknown".to_owned(),
    }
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
    let rev = resolve_rev(&repo_root);
    println!("cargo:rustc-env=MECHCORE_VERSION={game_build}-{rev}");
}
