"""Same-binary A/B capture through the real ZephyraUI MCP HTTP bridge.

Usage: python ab_capture.py <exe> <gate:0|1> <output.png> [http_port]

Assumes an MCP HTTP server is already listening on http_port with debug bridge
base port matching the app's ZEPHYRA_DEBUG_PORT. Only the env gate differs
between the two invocations; binary, route, viewport and crop are identical.
"""

import json
import os
import subprocess
import sys
import time
import urllib.request

BASE = "http://127.0.0.1:8993/mcp"


def rpc(method, params, sid):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode()
    req = urllib.request.Request(
        BASE,
        data=body,
        headers={
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
            "mcp-session-id": sid,
        },
    )
    with urllib.request.urlopen(req, timeout=20) as r:
        return json.loads(r.read().decode())


def init():
    body = json.dumps(
        {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2026-07-28",
                "capabilities": {},
                "clientInfo": {"name": "icon-aa-ab", "version": "1"},
            },
        }
    ).encode()
    req = urllib.request.Request(
        BASE,
        data=body,
        headers={"Content-Type": "application/json", "Accept": "application/json, text/event-stream"},
    )
    with urllib.request.urlopen(req, timeout=20) as r:
        return r.headers.get("mcp-session-id", "zephyra-1")


def call(sid, name, args):
    return rpc("tools/call", {"name": name, "arguments": args}, sid)


def main():
    exe, gate, out = sys.argv[1:4]
    port = int(sys.argv[4]) if len(sys.argv) > 4 else 8993
    global BASE
    BASE = f"http://127.0.0.1:{port}/mcp"
    sid = init()
    env = dict(os.environ)
    env["ZEPHYRA_DEBUG_PORT"] = "7980"
    env["ZEPHYRA_PATH_AA"] = gate
    env["ZEPHYRA_MCP_PORT"] = "7980"
    proc = subprocess.Popen([exe], env=env, cwd=r"E:\zephyra-workspace\tmp\icon-aa-gallery-src")
    try:
        window = None
        tree = None
        for _ in range(90):
            r = call(sid, "list_windows", {})
            wins = r.get("result", {}).get("structuredContent", {}).get("windows", [])
            online = [w for w in wins if w.get("status") == "connected"]
            if online:
                # A just-terminated app can linger as "connected" for a moment;
                # verify the candidate by actually reading its tree.
                candidate = max(int(w["id"]) for w in online)
                probe = call(sid, "get_tree", {"window_id": candidate})
                if not probe.get("isError") and probe.get("result", {}).get("content"):
                    window = candidate
                    tree = probe
                    break
            time.sleep(1)
        if window is None:
            raise RuntimeError(f"no responsive window: {r}")
        # Wait for the first real frame before forcing a full repaint.
        call(sid, "wait_frames", {"window_id": window, "frames": 3})
        txt = tree.get("result", {}).get("content", [{}])[0].get("text", "")
        props = call(sid, "get_props", {"window_id": window, "path": "0.1.0.1.0.1"})
        ptxt = props.get("result", {}).get("content", [{}])[0].get("text", "")
        shot = call(sid, "screenshot", {"window_id": window, "repaint": True, "path": out})
        print(json.dumps(
            {
                "window": window,
                "gate": gate,
                "tree_head": txt[:300],
                "home_props": ptxt,
                "screenshot": shot.get("result", {}).get("content", [{}])[0].get("text", ""),
            },
            ensure_ascii=False,
            indent=2,
        ))
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            proc.kill()


if __name__ == "__main__":
    main()
