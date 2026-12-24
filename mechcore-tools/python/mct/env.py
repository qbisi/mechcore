"""Single source of truth for mechcore-tools paths and external binary discovery.

Separates the stable `mechcore-tools/` package root from the versioned game
data repository (`GAME_VERSION`, `packs/mechabellum/`, `tests/`, `docs/{rules,terminology}/`)
and shared local `work/` storage so tools work identically inside the monorepo
and after splitting `mechcore-tools/` into a standalone repository.
"""

from __future__ import annotations

import os
from pathlib import Path
import re
import shutil
import subprocess

DEFAULT_STEAM_APP = Path.home() / (
    "Library/Application Support/Steam/steamapps/common/Mechabellum/Mechabellum.app"
)
_VERSION_RE = re.compile(r"[0-9]+(\.[0-9]+)+")
_active_data_root: Path | None = None


def tools_root() -> Path:
    """Return the `mechcore-tools/` root, independent of where game data lives."""
    override = os.environ.get("MECHCORE_TOOLS_ROOT")
    if override:
        return Path(override).expanduser().resolve()
    # mechcore-tools/python/mct/env.py -> parents[2] == mechcore-tools/
    return Path(__file__).resolve().parents[2]


def set_data_root(path: Path | str | None) -> Path | None:
    """Set (or clear) the process-wide explicit `--data-root` override."""
    global _active_data_root
    if path is None:
        _active_data_root = None
    else:
        _active_data_root = Path(path).expanduser().resolve()
    return _active_data_root


def _find_game_version_ancestor(start: Path) -> Path | None:
    cur = start.resolve()
    for candidate in (cur, *cur.parents):
        if (candidate / "GAME_VERSION").is_file():
            return candidate
    return None


def data_root(explicit: Path | str | None = None) -> Path:
    """Locate the game-data root containing `GAME_VERSION`.

    Resolution order:
    1. `explicit` argument
    2. active `--data-root` set via `set_data_root()`
    3. `MECHCORE_DATA_ROOT` environment variable
    4. walk up from current working directory looking for `GAME_VERSION`
    5. fallback: walk up from `tools_root()` looking for `GAME_VERSION` (monorepo)
    """
    if explicit is not None:
        return Path(explicit).expanduser().resolve()
    if _active_data_root is not None:
        return _active_data_root
    env_val = os.environ.get("MECHCORE_DATA_ROOT")
    if env_val:
        return Path(env_val).expanduser().resolve()
    found = _find_game_version_ancestor(Path.cwd())
    if found is not None:
        return found
    found = _find_game_version_ancestor(tools_root())
    if found is not None:
        return found
    raise FileNotFoundError(
        "cannot locate game data root (missing GAME_VERSION); "
        "pass --data-root PATH or set MECHCORE_DATA_ROOT"
    )


def work_root(data: Path | str | None = None) -> Path:
    """Locate the shared local `work/` directory.

    Uses `git rev-parse --path-format=absolute --git-common-dir` against the
    data root so every git worktree shares one `work/` store (keeping
    `decompile`, `zword`, `extract`, and `replay` aligned). Falls back to
    `<data_root>/work` outside a git checkout.
    """
    if data is None:
        env_val = os.environ.get("MECHCORE_WORK_ROOT")
        if env_val:
            return Path(env_val).expanduser().resolve()
    base = data_root(data)
    try:
        result = subprocess.run(
            ["git", "rev-parse", "--path-format=absolute", "--git-common-dir"],
            cwd=base,
            check=True,
            capture_output=True,
            text=True,
        )
        common = Path(result.stdout.strip())
        if common.name == ".git":
            return common.parent / "work"
    except (OSError, subprocess.CalledProcessError):
        pass
    return base / "work"


def decomp_root(data: Path | str | None = None) -> Path:
    """Return `<work_root>/decomp`."""
    return work_root(data) / "decomp"


def pack_dir(data: Path | str | None = None, name: str = "mechabellum") -> Path:
    """Return `<data_root>/packs/<name>`."""
    return data_root(data) / "packs" / name


def catalogs_dir(data: Path | str | None = None) -> Path:
    """Return `<data_root>/packs/mechabellum/data` (the active game pack's data shards)."""
    return pack_dir(data, "mechabellum") / "data"


def game_version(data: Path | str | None = None) -> str:
    """Read and validate the active game version from `<data_root>/GAME_VERSION`."""
    version_file = data_root(data) / "GAME_VERSION"
    version = version_file.read_text(encoding="utf-8").strip()
    if not _VERSION_RE.fullmatch(version):
        raise ValueError(f"{version_file} names no game version ({version!r})")
    return version


def steam_app(explicit: Path | str | None = None) -> Path:
    """Locate the installed macOS `Mechabellum.app` bundle."""
    if explicit is not None:
        return Path(explicit).expanduser()
    env_val = os.environ.get("MECHABELLUM_APP")
    if env_val:
        return Path(env_val).expanduser()
    return DEFAULT_STEAM_APP


def steam_data_dir(explicit: Path | str | None = None) -> Path:
    """Locate `Mechabellum.app/Contents/Resources/Data`."""
    if explicit is not None:
        return Path(explicit).expanduser()
    return steam_app() / "Contents/Resources/Data"


def mechcore_bin(explicit: Path | str | None = None, *, data: Path | str | None = None) -> Path:
    """Locate the `mechcore` binary: explicit -> MECHCORE_BIN -> PATH -> `<data_root>/target/release/mechcore`."""
    if explicit is not None:
        return Path(explicit).expanduser()
    env_val = os.environ.get("MECHCORE_BIN")
    if env_val:
        return Path(env_val).expanduser()
    in_path = shutil.which("mechcore")
    if in_path:
        return Path(in_path)
    return data_root(data) / "target/release/mechcore"


def tools_bin(explicit: Path | str | None = None) -> Path:
    """Locate the `mechcore-tools` binary: explicit -> MECHCORE_TOOLS_BIN -> PATH -> `<tools_root>/target/release/mechcore-tools`."""
    if explicit is not None:
        return Path(explicit).expanduser()
    env_val = os.environ.get("MECHCORE_TOOLS_BIN")
    if env_val:
        return Path(env_val).expanduser()
    in_path = shutil.which("mechcore-tools")
    if in_path:
        return Path(in_path)
    return tools_root() / "target/release/mechcore-tools"


def default_player_out(data: Path | str | None = None) -> Path:
    """Default output directory for offline player assets in the monorepo."""
    return data_root(data) / "apps/mechbench/web/public/player"


def extract_data_root_arg(argv: list[str] | None) -> tuple[Path | None, list[str]]:
    """Strip `--data-root PATH` / `--data-root=PATH` before `--` from an argv list."""
    if argv is None:
        return None, []
    found: Path | None = None
    rest: list[str] = []
    idx = 0
    while idx < len(argv):
        token = argv[idx]
        if token == "--":
            rest.extend(argv[idx:])
            break
        if token == "--data-root":
            if idx + 1 >= len(argv):
                raise ValueError("--data-root requires a path")
            found = Path(argv[idx + 1])
            idx += 2
            continue
        if token.startswith("--data-root="):
            found = Path(token.split("=", 1)[1])
            idx += 1
            continue
        rest.append(token)
        idx += 1
    return found, rest
