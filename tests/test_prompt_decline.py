"""Opt-in Windows check: an API 18 prompt must be answered, not ignored.

A `rex.ui` prompt is offered to every connected app, and each one answers it or
replies `not_supported`. A client that ignores it leaves the prompt open on the
server until its timeout. This test starts a disposable server whose config
defines such an action, runs a freshly built flex against it, and requires the
server to log that the prompt ended because this client could not show it.

Set FLEX_PROMPT_TEST_EXE to check a different build; the installed 0.0.10 build
leaves the prompt unanswered and this test fails against it.
"""
import asyncio, base64, json, os, socket, subprocess, tempfile, time
from pathlib import Path
import websockets

ROOT = Path(__file__).resolve().parents[1]
EXE = Path(os.environ.get("FLEX_PROMPT_TEST_EXE") or ROOT / "target/release/flex.exe")
CONFIG = """
rex.action({ name = "probe_prompt", title = "Probe prompt", run = function()
  local name = rex.ui.input({ title = "Name", placeholder = "type something" })
  return { name = name }
end })
"""


def win(path):
    return subprocess.check_output(["wslpath", "-w", str(path)], text=True).strip()


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


async def control(base):
    ws = await websockets.connect(
        base.replace("http://", "ws://") + "/api/control",
        subprotocols=["rex.control.v1"],
        max_size=None,
    )
    await ws.send(json.dumps({
        "type": "hello",
        "client": {"kind": "agent", "name": "prompt-decline-test"},
        "api_revision": 18,
        "api_min_revision": 8,
    }))
    welcome = json.loads(await ws.recv())
    assert welcome["type"] == "welcome", welcome
    return ws, welcome


class Rpc:
    def __init__(self, ws):
        self.ws, self.seq = ws, 0

    async def call(self, method, payload):
        self.seq += 1
        ident = str(self.seq)
        await self.ws.send(json.dumps({"type": "request", "id": ident, "method": method, "payload": payload}))
        while True:
            msg = json.loads(await self.ws.recv())
            if msg.get("type") == "response" and msg.get("id") == ident:
                return msg.get("error"), msg.get("payload", {})


async def app_client_id(rpc, deadline=20):
    until = time.monotonic() + deadline
    while time.monotonic() < until:
        error, payload = await rpc.call("client.list", {})
        assert not error, error
        for client in payload.get("clients", []):
            name = (client.get("info") or {}).get("name") or ""
            if name.lower().startswith("flex"):
                return client["client_id"]
        await asyncio.sleep(0.5)
    raise AssertionError("flex never connected to the test server")


async def run(base, folder):
    ws, welcome = await control(base)
    assert welcome["api_revision"] >= 18, welcome
    rpc = Rpc(ws)
    await rpc.call("session.attach_all", {"event_scope": "session"})
    error, created = await rpc.call("session.create", {
        "label": "prompt-decline",
        "initial_windows": [{"layout": {"block": {"flavor": "com.superlogical.terminal.shell"}}}],
    })
    assert not error, error
    sid = created["session_id"]
    assert not (await rpc.call("session.attach", {"session_id": sid}))[0]
    await app_client_id(rpc)
    started = time.monotonic()
    try:
        error, _ = await asyncio.wait_for(rpc.call("client.action", {"action": "probe_prompt", "session_id": sid}), timeout=12)
    except asyncio.TimeoutError:
        raise AssertionError("the asking action is still blocked on the prompt after 12s")
    elapsed = time.monotonic() - started
    print(f"client.action returned after {elapsed:.1f}s: {error}", flush=True)
    assert elapsed < 10, f"the prompt was left waiting for its timeout ({elapsed:.1f}s)"
    # The prompt is answered by the app, so the server says why it ended.
    until = time.monotonic() + 5
    while time.monotonic() < until and "client prompt ended" not in (folder / "server.log").read_text():
        await asyncio.sleep(0.2)
    log = (folder / "server.log").read_text()
    assert "client prompt ended" in log, "the client never answered the prompt"
    assert not (await rpc.call("session.destroy", {"session_id": sid}))[0]
    await ws.close()


def main():
    with tempfile.TemporaryDirectory(prefix="prompt-decline-", dir=ROOT / "dist") as tmp:
        folder = Path(tmp)
        (folder / "init.lua").write_text(CONFIG)
        (folder / "appdata/flex").mkdir(parents=True)
        (folder / "appdata/flex/shrew.json").write_text(json.dumps({
            "servers": [],
            "settings": {"flex.sidebar": False, "flex.files_open": False, "flex.acrylic": False},
        }))
        base = f"http://127.0.0.1:{free_port()}"
        with open(folder / "server.log", "w") as log:
            server = subprocess.Popen([
                "rex", "server", "run", "--listen", base, "--allow-anonymous",
                "--restore=false", "--log-level", "debug", "--state-dir", str(folder / "state"),
                "--config", str(folder / "init.lua"),
            ], stdout=log, stderr=log)
            pid = None
            try:
                time.sleep(1)
                script = (
                    f"$env:APPDATA='{win(folder/'appdata')}';"
                    f"$p=Start-Process '{win(EXE)}' -ArgumentList @('{base}','--label','flex-prompt-test') -PassThru;"
                    f"$p.Id | Set-Content '{win(folder/'pid.txt')}'"
                )
                subprocess.Popen(["powershell.exe", "-NoProfile", "-EncodedCommand", base64.b64encode(script.encode("utf-16le")).decode()])
                until = time.monotonic() + 20
                while not (folder / "pid.txt").exists():
                    assert time.monotonic() < until, "flex did not start"
                    time.sleep(0.1)
                pid = int((folder / "pid.txt").read_text(encoding="utf-8-sig"))
                asyncio.run(run(base, folder))
            finally:
                if pid:
                    subprocess.run(["powershell.exe", "-NoProfile", "-Command",
                                    f"Get-Process -Id {pid} -ErrorAction SilentlyContinue | Stop-Process -Force"], timeout=15)
                server.terminate()
                server.wait(timeout=5)
                (ROOT / "dist" / "last-prompt-server.log").write_text((folder / "server.log").read_text())


if __name__ == "__main__":
    main()
