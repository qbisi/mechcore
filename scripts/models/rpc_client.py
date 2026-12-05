"""Long-lived pipelined JSON-RPC 2.0 client for `mechcore rpc --parallel`.

Uses only the Python 3 standard library. A dedicated reader thread dispatches
responses by request ID while an in-flight semaphore bounds queued writes so
stdin/stdout pipes never deadlock across large concurrent simulation batches.
"""

from __future__ import annotations

from collections import deque
import itertools
import json
from pathlib import Path
import subprocess
import threading
from typing import Any


class RpcError(RuntimeError):
    """Raised when `mechcore rpc` returns an error or terminates unexpectedly."""

    def __init__(self, message: str, payload: dict[str, Any] | None = None) -> None:
        super().__init__(message)
        self.payload = payload or {}


class _Pending:
    __slots__ = ("event", "response")

    def __init__(self) -> None:
        self.event = threading.Event()
        self.response: dict[str, Any] | None = None


class RpcClient:
    """Thread-safe pipelined client around a persistent `mechcore rpc` worker."""

    def __init__(
        self,
        mechcore_bin: str | Path,
        *,
        parallel: int = 64,
        max_inflight: int | None = None,
        stderr_log: Path | None = None,
    ) -> None:
        self.mechcore_bin = str(mechcore_bin)
        self.parallel = max(1, int(parallel))
        self.max_inflight = max(16, max_inflight or self.parallel * 2)
        self.stderr_log = stderr_log
        self._proc: subprocess.Popen[str] | None = None
        self._id_counter = itertools.count(1)
        self._write_lock = threading.Lock()
        self._pending_lock = threading.Lock()
        self._pending: dict[int, _Pending] = {}
        self._inflight_sem = threading.Semaphore(self.max_inflight)
        self._reader_thread: threading.Thread | None = None
        self._stderr_thread: threading.Thread | None = None
        self._stderr_tail: deque[str] = deque(maxlen=50)
        self._closed = False
        self._fatal_error: BaseException | None = None

    def __enter__(self) -> RpcClient:
        self.start()
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.close()

    def start(self) -> dict[str, Any]:
        """Spawn `mechcore rpc` and complete the `initialize` handshake."""
        if self._proc is not None:
            return {}
        self._proc = subprocess.Popen(
            [self.mechcore_bin, "rpc", "--parallel", str(self.parallel)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        self._reader_thread = threading.Thread(
            target=self._read_stdout_loop, name="mechcore-rpc-reader", daemon=True
        )
        self._reader_thread.start()
        self._stderr_thread = threading.Thread(
            target=self._read_stderr_loop, name="mechcore-rpc-stderr", daemon=True
        )
        self._stderr_thread.start()
        return self.call("initialize", {})

    def _read_stderr_loop(self) -> None:
        assert self._proc is not None and self._proc.stderr is not None
        log_fp = None
        try:
            if self.stderr_log is not None:
                self.stderr_log.parent.mkdir(parents=True, exist_ok=True)
                log_fp = self.stderr_log.open("a", encoding="utf-8")
            for raw in self._proc.stderr:
                line = raw.rstrip("\n")
                self._stderr_tail.append(line)
                if log_fp is not None:
                    log_fp.write(line + "\n")
                    log_fp.flush()
        finally:
            if log_fp is not None:
                log_fp.close()

    def _read_stdout_loop(self) -> None:
        assert self._proc is not None and self._proc.stdout is not None
        try:
            for raw in self._proc.stdout:
                line = raw.strip()
                if not line:
                    continue
                msg = json.loads(line)
                req_id = msg.get("id")
                if req_id is None:
                    continue
                with self._pending_lock:
                    slot = self._pending.pop(int(req_id), None)
                if slot is not None:
                    slot.response = msg
                    slot.event.set()
                self._inflight_sem.release()
        except BaseException as exc:  # pragma: no cover - defensive cleanup
            self._fatal_error = exc
        finally:
            with self._pending_lock:
                remaining = list(self._pending.values())
                self._pending.clear()
            for slot in remaining:
                slot.event.set()
                self._inflight_sem.release()

    def submit(self, method: str, params: dict[str, Any]) -> _Pending:
        """Queue one JSON-RPC request without waiting for completion."""
        if self._closed or self._proc is None or self._proc.stdin is None:
            raise RpcError("RPC client is not running")
        if self._fatal_error is not None:
            raise RpcError(f"RPC reader failed: {self._fatal_error}")
        self._inflight_sem.acquire()
        req_id = next(self._id_counter)
        slot = _Pending()
        with self._pending_lock:
            self._pending[req_id] = slot
        payload = json.dumps(
            {"jsonrpc": "2.0", "id": req_id, "method": method, "params": params},
            separators=(",", ":"),
        )
        try:
            with self._write_lock:
                self._proc.stdin.write(payload + "\n")
                self._proc.stdin.flush()
        except OSError as exc:
            with self._pending_lock:
                self._pending.pop(req_id, None)
            self._inflight_sem.release()
            tail = "\n".join(self._stderr_tail)
            raise RpcError(f"failed writing to mechcore rpc: {exc}\n{tail}") from exc
        return slot

    def await_response(self, slot: _Pending) -> dict[str, Any]:
        """Wait for one submitted request and return raw JSON-RPC reply."""
        slot.event.wait()
        if slot.response is None:
            tail = "\n".join(self._stderr_tail)
            raise RpcError(f"mechcore rpc exited before replying: {tail}")
        return slot.response

    def call(self, method: str, params: dict[str, Any]) -> dict[str, Any]:
        """Send one request and return `result`, raising `RpcError` on failure."""
        resp = self.await_response(self.submit(method, params))
        if "error" in resp:
            err = resp["error"]
            raise RpcError(err.get("message", "RPC error"), err)
        return resp["result"]

    def call_many(self, requests: list[tuple[str, dict[str, Any]]]) -> list[dict[str, Any]]:
        """Pipeline a list of `(method, params)` calls preserving order."""
        if not requests:
            return []
        slots: list[_Pending | None] = [None] * len(requests)
        slots_ready = [threading.Event() for _ in range(len(requests))]
        writer_exc: list[BaseException] = []

        def _send() -> None:
            try:
                for idx, (method, params) in enumerate(requests):
                    slots[idx] = self.submit(method, params)
                    slots_ready[idx].set()
            except BaseException as exc:  # pragma: no cover - defensive
                writer_exc.append(exc)
                for ev in slots_ready:
                    ev.set()

        t = threading.Thread(target=_send, daemon=True)
        t.start()
        out: list[dict[str, Any]] = []
        for idx in range(len(requests)):
            slots_ready[idx].wait()
            if writer_exc and slots[idx] is None:
                raise writer_exc[0]
            slot = slots[idx]
            assert slot is not None
            out.append(self.await_response(slot))
        t.join()
        return out

    def catalog(self) -> dict[str, Any]:
        """Fetch `catalog.json` via `mechcore rpc catalog`."""
        return self.call("catalog", {})

    def convert_match_round(
        self,
        match_text: str,
        round_num: int,
        *,
        apply_actions: bool = True,
        expanded: bool = True,
    ) -> dict[str, Any]:
        """Convert one round from a match YAML document into standalone state."""
        res = self.call(
            "convert",
            {
                "input": match_text,
                "to": "state",
                "round": round_num,
                "apply_actions": apply_actions,
                "expanded": expanded,
            },
        )
        return res["state"]

    def expand_state(self, state_obj: dict[str, Any]) -> dict[str, Any]:
        """Run `convert` (`state -> state, expanded=True`) to expand `sub_effects`."""
        res = self.call(
            "convert",
            {
                "input": state_obj,
                "to": "state",
                "expanded": True,
            },
        )
        return res["state"]

    def simulate_batch(self, jobs: list[tuple[dict[str, Any], int]]) -> list[dict[str, Any]]:
        """Run a pipelined batch of `(state_obj, seed)` full-outcome simulations.

        Uses two-thread submit+collect when `len(jobs) >= max_inflight` so arbitrarily
        large batches stay streamed without pipe backpressure stalls.
        """
        if not jobs:
            return []
        slots: list[_Pending | None] = [None] * len(jobs)
        slots_ready = [threading.Event() for _ in range(len(jobs))]
        submit_error: list[BaseException] = []

        def _sender() -> None:
            try:
                for idx, (state_obj, seed) in enumerate(jobs):
                    slots[idx] = self.submit(
                        "simulate",
                        {
                            "context": {"state": state_obj},
                            "seed": int(seed),
                            "collect": {"outcome": "outcome"},
                        },
                    )
                    slots_ready[idx].set()
            except BaseException as exc:  # pragma: no cover - defensive
                submit_error.append(exc)
                for ev in slots_ready:
                    ev.set()

        sender = threading.Thread(target=_sender, name="mechcore-rpc-sender", daemon=True)
        sender.start()

        out: list[dict[str, Any]] = []
        for idx in range(len(jobs)):
            slots_ready[idx].wait()
            if submit_error and slots[idx] is None:
                raise submit_error[0]
            slot = slots[idx]
            assert slot is not None
            resp = self.await_response(slot)
            if "error" in resp:
                err = resp["error"]
                reason = err.get("data", {}).get("reason") or err.get("message", "unknown error")
                out.append({"ok": False, "error": reason, "raw_error": err})
            else:
                res = resp["result"]
                if not res.get("settled"):
                    out.append({"ok": False, "error": f"unsettled stop={res.get('stop')!r}"})
                else:
                    out.append(
                        {
                            "ok": True,
                            "tick": res["tick"],
                            "outcome": res["collect"]["outcome"],
                            "warnings": res.get("warnings", []),
                        }
                    )
        sender.join()
        return out

    def close(self) -> None:
        """Shut down the `mechcore rpc` child process cleanly."""
        if self._closed:
            return
        self._closed = True
        proc = self._proc
        if proc is None:
            return
        try:
            if proc.stdin and not proc.stdin.closed:
                proc.stdin.close()
        except OSError:
            pass
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
        for pipe in (proc.stdout, proc.stderr):
            if pipe and not pipe.closed:
                try:
                    pipe.close()
                except OSError:
                    pass
        self._proc = None
