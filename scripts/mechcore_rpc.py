"""Pure standard-library JSON-RPC 2.0 client helpers for `mechcore rpc`."""

from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import subprocess

ROOT = Path(__file__).resolve().parent.parent


class RpcCallError(RuntimeError):
    """Raised when `mechcore rpc` returns a JSON-RPC error object."""

    def __init__(self, code: int, message: str, data: object = None):
        self.code = code
        self.message = message
        self.data = data
        detail = f" ({data['reason']})" if isinstance(data, dict) and data.get("reason") else ""
        super().__init__(f"RPC error {code}: {message}{detail}")


def find_binary(explicit: Path | str | None = None) -> Path:
    """Locate the `mechcore` binary (explicit path, target/release, target/debug, or PATH)."""
    if explicit is not None:
        return Path(explicit)
    for candidate in (ROOT / "target/release/mechcore", ROOT / "target/debug/mechcore"):
        if candidate.is_file() and os.access(candidate, os.X_OK):
            return candidate
    in_path = shutil.which("mechcore")
    if in_path:
        return Path(in_path)
    return ROOT / "target/release/mechcore"


def find_pack(explicit: Path | str | None = None) -> str:
    """Locate the ModPack target (explicit value, MECHCORE_PACK, or repo packs/mechabellum)."""
    if explicit is not None:
        return str(explicit)
    env_pack = os.environ.get("MECHCORE_PACK")
    if env_pack:
        return env_pack
    return str(ROOT / "packs/mechabellum")


def pack_selector_flag(binary: Path | str) -> str:
    """Return `--pack` for ModPack v3 binaries, or `--profile` for older pre-refactor binaries."""
    try:
        proc = subprocess.run(
            [str(binary), "--help"],
            capture_output=True,
            text=True,
            check=False,
        )
        if "--pack " in proc.stdout or "--pack <" in proc.stdout:
            return "--pack"
    except OSError:
        pass
    return "--profile"


class MechcoreRpc:
    """Persistent `mechcore rpc` child session over stdio JSONL."""

    def __init__(
        self,
        binary: Path | str | None = None,
        *,
        parallel: int | None = None,
        pack: Path | str | None = None,
    ):
        self.binary = find_binary(binary)
        self.parallel = parallel
        self.pack = find_pack(pack)
        self._proc: subprocess.Popen[str] | None = None
        self._next_id = 0

    def __enter__(self) -> MechcoreRpc:
        cmd = [str(self.binary), pack_selector_flag(self.binary), str(self.pack), "rpc"]
        if self.parallel is not None:
            cmd.extend(["--parallel", str(self.parallel)])
        self._proc = subprocess.Popen(
            cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            encoding="utf-8",
        )
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        proc = self._proc
        self._proc = None
        if proc is None:
            return
        if proc.stdin and not proc.stdin.closed:
            proc.stdin.close()
        proc.wait()

    def call(self, method: str, params: dict) -> dict:
        if self._proc is None or self._proc.stdin is None or self._proc.stdout is None:
            raise RuntimeError("MechcoreRpc session is not open")
        self._next_id += 1
        req_id = self._next_id
        payload = json.dumps({"jsonrpc": "2.0", "id": req_id, "method": method, "params": params})
        self._proc.stdin.write(payload + "\n")
        self._proc.stdin.flush()
        while True:
            line = self._proc.stdout.readline()
            if not line:
                raise ValueError("mechcore rpc closed stdout before replying")
            if not line.strip():
                continue
            reply = json.loads(line)
            if reply.get("id") != req_id:
                raise ValueError(f"unexpected RPC reply id {reply.get('id')!r}, expected {req_id!r}")
            if "error" in reply:
                err = reply["error"]
                raise RpcCallError(err.get("code", -32603), err.get("message", ""), err.get("data"))
            return reply["result"]

    def convert(
        self,
        document: str | dict,
        to: str,
        *,
        round_number: int | None = None,
        apply_actions: bool | None = None,
        expanded: bool | None = None,
    ) -> dict:
        params: dict[str, object] = {"input": document, "to": to}
        if round_number is not None:
            params["round"] = round_number
        if apply_actions is not None:
            params["apply_actions"] = apply_actions
        if expanded is not None:
            params["expanded"] = expanded
        return self.call("convert", params)


def convert_document(
    binary: Path | str | None,
    document: str | dict,
    to: str,
    **kwargs,
) -> dict:
    """One-shot wrapper around `MechcoreRpc.convert`."""
    with MechcoreRpc(binary) as client:
        return client.convert(document, to, **kwargs)
