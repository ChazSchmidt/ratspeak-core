"""An upstream Reticulum phone on a computer's `ratspeak.bridge`.

Usage: phone.py <config_dir> <port> <device hash> <secret> <host header>
Connects to 127.0.0.1:<port> and prints one JSON line per step, {"step": ...}.
A stranger's Link (anonymous, then identified) asks /login and /page; the
phone's Link pairs with /pair until approved, asks /page without a session,
/login, then reads "target <path>" from stdin and opens it and the page.
Exits 1 after {"step": "error"}.
"""
import collections
import json
import os
import sys
import threading
import time
import zlib

here = os.path.dirname(os.path.abspath(__file__))
workspace = os.path.abspath(os.path.join(here, "..", "..", "..", "..", "..", ".."))
sys.path.insert(0, os.environ.get("RATSPEAK_UPSTREAM_RETICULUM_DIR") or os.path.join(workspace, "upstream", "Reticulum"))

import RNS  # noqa: E402

assert RNS.__version__ == os.environ.get("RATSPEAK_UPSTREAM_RNS_VERSION", "1.6.2"), RNS.__version__

config_dir, port, dest_hex, secret_hex, host = sys.argv[1:6]
dest_hash, secret = bytes.fromhex(dest_hex), bytes.fromhex(secret_hex)
WAIT = 30


def emit(step, **fields):
    print(json.dumps({"step": step, **fields}), flush=True)


# Upstream's debug log, kept to say what it saw when a step fails.
recent = collections.deque(maxlen=150)


def fail(detail):
    emit("error", detail=detail, log=list(recent))
    os._exit(1)


def plain(value):
    if isinstance(value, bytes):
        return value.hex()
    if isinstance(value, dict):
        return {str(k): plain(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [plain(v) for v in value]
    return value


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
  [[computer]]
    type = TCPClientInterface
    enabled = yes
    target_host = 127.0.0.1
    target_port = {port}
""")

RNS.Reticulum(config_dir, loglevel=RNS.LOG_DEBUG, logdest=recent.append)

deadline = time.time() + WAIT
while not RNS.Transport.has_path(dest_hash):
    if time.time() > deadline:
        fail("no path to the computer")
    RNS.Transport.request_path(dest_hash)
    time.sleep(1)
device = RNS.Identity.recall(dest_hash)
destination = RNS.Destination(device, RNS.Destination.OUT, RNS.Destination.SINGLE, "ratspeak", "bridge")
if destination.hash != dest_hash:
    fail("ratspeak.bridge hashes differently")
emit("path", device_key=device.get_public_key().hex())


# Upstream registers a request's receipt only after sending it and drops a reply that comes
# first (Link.request, handle_response). Inbound packets wait while a request is sent,
# and the request waits for the first one, so every reply overtakes its receipt.
def hold_replies(link):
    link.sending, link.arrived = threading.RLock(), threading.Event()
    receive, handle = link.receive, link.handle_response

    def held(packet):
        link.arrived.set()
        with link.sending:
            receive(packet)

    def handled(request_id, *args, **kwargs):
        if not any(pending.request_id == request_id for pending in link.pending_requests):
            recent.append(f"a reply to {request_id.hex()} matched no request")
        return handle(request_id, *args, **kwargs)

    link.receive, link.handle_response = held, handled


_send = RNS.Packet.send


def send_then_await_reply(packet):
    sent = _send(packet)
    if sent and packet.context == RNS.Packet.REQUEST and hasattr(packet.destination, "arrived"):
        packet.destination.arrived.wait(5)
    return sent


RNS.Packet.send = send_then_await_reply


def open_link():
    ready = threading.Event()
    link = RNS.Link(destination, established_callback=lambda _: ready.set())
    hold_replies(link)
    if not ready.wait(WAIT):
        fail("no Link")
    return link


def request(link, path, data):
    done, out = threading.Event(), {}

    def responded(receipt):
        out["response"] = receipt.response
        done.set()

    def failed(receipt):
        out["failed"] = receipt.status
        done.set()

    sent = time.time()
    with link.sending:
        link.arrived.clear()
        receipt = link.request(path, data, response_callback=responded, failed_callback=failed, timeout=WAIT)
    if not receipt:
        fail(f"{path} was not sent: link status {link.status}")
    if not done.wait(WAIT + 5) or "failed" in out:
        # Whether the Link closed under the request or no answer came in time.
        fail(
            f"{path} failed: {out} after {time.time() - sent:.1f} s, link status {link.status}, "
            f"teardown reason {getattr(link, 'teardown_reason', None)}"
        )
    return out["response"]


def get(target, extra=""):
    return f"GET {target} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: upstream\r\n{extra}\r\n".encode()


def http(response):
    # The computer packs a long reply as raw DEFLATE under "z".
    if isinstance(response, dict) and isinstance(response.get("z"), bytes):
        response = zlib.decompress(response["z"], -15)
    if not isinstance(response, bytes):
        fail(f"not an HTTP response: {plain(response)}")
    head, _, body = response.partition(b"\r\n\r\n")
    lines = head.decode().split("\r\n")
    headers = {}
    for line in lines[1:]:
        name, _, value = line.partition(":")
        headers[name.strip().lower()] = value.strip()
    return int(lines[0].split(" ")[1]), headers, body.decode("utf-8", "replace")


stranger = open_link()
emit("anonymous_login", reply=plain(request(stranger, "/login", {})))
stranger.identify(RNS.Identity())
emit("unpaired_login", reply=plain(request(stranger, "/login", {})))
emit("unpaired_page", reply=plain(request(stranger, "/page", get("/"))))
stranger.teardown()

phone = RNS.Identity()
link = open_link()
link.identify(phone)
pair = {"v": 1, "s": secret, "n": "Upstream phone"}
reply = request(link, "/pair", pair)
emit("pair", reply=plain(reply), phone=phone.hash.hex(), phone_key=phone.get_public_key().hex())
deadline = time.time() + 60
while isinstance(reply, dict) and reply.get("r") == "pending":
    if time.time() > deadline:
        fail("never approved")
    time.sleep(0.5)
    reply = request(link, "/pair", pair)
emit("paired", reply=plain(reply))

status, _, body = http(request(link, "/page", get("/")))
emit("page_without_session", status=status, body=body)

emit("login", reply=plain(request(link, "/login", {})))
target = sys.stdin.readline().strip().split(" ", 1)[1]
status, headers, _ = http(request(link, "/page", get(target)))
emit("redirect", status=status, headers=headers)
cookie = headers.get("set-cookie", "").split(";")[0]
response = request(link, "/page", get("/", f"Cookie: {cookie}\r\n"))
status, headers, body = http(response)
packed = len(response["z"]) if isinstance(response, dict) else None
size = len(zlib.decompress(response["z"], -15)) if isinstance(response, dict) else len(response)
emit("page", status=status, headers=headers, body=body, size=size, packed=packed, mdu=link.mdu, mtu=link.get_mtu())
emit("done")
sys.stdin.read()
