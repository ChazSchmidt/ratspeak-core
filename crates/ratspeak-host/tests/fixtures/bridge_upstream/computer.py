"""An upstream Reticulum computer serving `ratspeak.bridge`.

Usage: computer.py <config_dir> <port> <secret>
Listens on 127.0.0.1:<port> and prints one JSON line per event, {"step": ...},
starting with "ready" (destination hash and public key). /pair answers
"pending" until stdin says "approve"; /login issues a code; /page answers a
fixed 400 KB response, larger than a TCP Link's MDU, until stdin says "unpair".
"""
import base64
import hashlib
import json
import os
import random
import sys
import threading

here = os.path.dirname(os.path.abspath(__file__))
workspace = os.path.abspath(os.path.join(here, "..", "..", "..", "..", "..", ".."))
sys.path.insert(0, os.environ.get("RATSPEAK_UPSTREAM_RETICULUM_DIR") or os.path.join(workspace, "upstream", "Reticulum"))

import RNS  # noqa: E402

assert RNS.__version__ == os.environ.get("RATSPEAK_UPSTREAM_RNS_VERSION", "1.6.2"), RNS.__version__

config_dir, port, secret_hex = sys.argv[1:4]
secret = bytes.fromhex(secret_hex)
NAME = "Upstream computer"
body = base64.b64encode(random.Random(7).randbytes(300_000))
RESPONSE = (
    b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: %d\r\nCache-Control: no-store\r\n\r\n"
    % len(body)
) + body


def emit(step, **fields):
    print(json.dumps({"step": step, **fields}), flush=True)


os.makedirs(config_dir, exist_ok=True)
with open(os.path.join(config_dir, "config"), "w") as f:
    f.write(f"""[reticulum]
  enable_transport = no
  share_instance = no

[stamps]
  # Both ends make and require cheap stamps, enforced: a value-25 stamp is slow.
  destination_value = 8
  destination_cost = 8
  pr_value = 8
  pr_cost = 8

[logging]
  loglevel = 2

[interfaces]
  [[phone]]
    type = TCPServerInterface
    enabled = yes
    listen_ip = 127.0.0.1
    listen_port = {port}
""")

RNS.Reticulum(config_dir)
identity = RNS.Identity()
destination = RNS.Destination(identity, RNS.Destination.IN, RNS.Destination.SINGLE, "ratspeak", "bridge")
lock = threading.Lock()
state = {"approved": False, "paired": None, "polls": 0}


def paired(remote_identity):
    return remote_identity is not None and remote_identity.hash == state["paired"]


def pair(path, data, request_id, link_id, remote_identity, requested_at):
    if remote_identity is None:
        return {"e": "bad"}
    if not isinstance(data, dict) or data.get("v") != 1 or data.get("s") != secret or not isinstance(data.get("n"), str):
        return {"e": "bad"}
    with lock:
        state["polls"] += 1
        answer = "approved" if state["approved"] else "pending"
        if state["approved"]:
            state["paired"] = remote_identity.hash
        emit(
            "pair",
            n=state["polls"],
            state=answer,
            phone=remote_identity.hash.hex(),
            phone_key=remote_identity.get_public_key().hex(),
            name=data["n"],
        )
    return {"r": answer, "n": NAME}


def login(path, data, request_id, link_id, remote_identity, requested_at):
    if not paired(remote_identity):
        return {"e": "unpaired"}
    code = os.urandom(16)
    emit("login", code=code.hex())
    return {"c": code, "t": 60}


def page(path, data, request_id, link_id, remote_identity, requested_at):
    if not paired(remote_identity):
        emit("page_refused")
        return {"e": "unpaired"}
    if not isinstance(data, bytes):
        return {"e": "bad"}
    link = next((link for link in destination.links if link.link_id == link_id), None)
    emit(
        "page",
        head=data.decode("utf-8", "replace"),
        size=len(RESPONSE),
        mdu=link.mdu if link else None,
        mtu=link.get_mtu() if link else None,
        sha256=hashlib.sha256(RESPONSE).hexdigest(),
    )
    return RESPONSE


destination.register_request_handler("/pair", pair, allow=RNS.Destination.ALLOW_ALL)
destination.register_request_handler("/login", login, allow=RNS.Destination.ALLOW_ALL)
destination.register_request_handler("/page", page, allow=RNS.Destination.ALLOW_ALL)
emit("ready", dest=destination.hash.hex(), key=identity.get_public_key().hex())

for line in sys.stdin:
    with lock:
        if line.strip() == "approve":
            state["approved"] = True
        elif line.strip() == "unpair":
            state["paired"] = None
