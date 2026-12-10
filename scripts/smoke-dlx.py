"""Offline sidecar smoke test: dynamic port, auth, response shape and parent EOF."""
import argparse
import json
from pathlib import Path
import queue
import subprocess
import threading
import urllib.error
import urllib.request
import uuid

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    proc = subprocess.Popen([str(args.binary.resolve())], stdin=subprocess.PIPE,
                            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    ready = queue.Queue()
    def drain():
        for line in proc.stdout:
            if line.startswith("TRANSLATEROUTE_DLX_READY "):
                ready.put(int(line.split()[-1]))
    threading.Thread(target=drain, daemon=True).start()
    token = uuid.uuid4().hex
    try:
        proc.stdin.write(token + "\n")
        proc.stdin.flush()
        port = ready.get(timeout=15)
        assert 0 < port < 65536
        endpoint = f"http://127.0.0.1:{port}/translate"
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        def request(key):
            req = urllib.request.Request(endpoint,
                data=json.dumps({"text":"   ","source_lang":"AUTO","target_lang":"ZH"}).encode(),
                headers={"Content-Type":"application/json","Authorization":"Bearer "+key})
            with opener.open(req, timeout=5) as response:
                return response.status, json.load(response)
        try:
            request("wrong-token")
        except urllib.error.HTTPError as error:
            assert error.code == 401, error.code
        else:
            raise AssertionError("wrong token accepted")
        # Empty/whitespace text is handled locally by DLX; no upstream call.
        status, body = request(token)
        assert status == 200 and body["code"] == 200 and body["data"] == "   ", body
        proc.stdin.close()
        assert proc.wait(timeout=5) == 0
        print("Sidecar startup, auth, response and parent-EOF smoke passed")
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()

if __name__ == "__main__":
    main()
