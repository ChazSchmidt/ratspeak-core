"""An upstream LXMF peer that reports the MTU of each delivery Link it accepts.

Usage: lxmf_peer.py <config_dir> <port>
Prints "ready <delivery hash> <public key>" once listening, announces its
delivery destination every second, prints "link_mtu <bytes>" when a delivery
Link is established and "delivered <attachment bytes>" per message.
"""
import os
import sys
import threading
import time

here = os.path.dirname(os.path.abspath(__file__))
workspace = os.path.abspath(os.path.join(here, "..", "..", "..", "..", "..", ".."))
for env, name in (("RATSPEAK_UPSTREAM_RETICULUM_DIR", "Reticulum"), ("RATSPEAK_UPSTREAM_LXMF_DIR", "LXMF")):
    sys.path.insert(0, os.environ.get(env) or os.path.join(workspace, "upstream", name))

import RNS  # noqa: E402
import LXMF  # noqa: E402

assert RNS.__version__ == os.environ.get("RATSPEAK_UPSTREAM_RNS_VERSION", "1.6.2"), RNS.__version__

config_dir, port = sys.argv[1], int(sys.argv[2])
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
  [[rust]]
    type = TCPServerInterface
    enabled = yes
    listen_ip = 127.0.0.1
    listen_port = {port}
""")

RNS.Reticulum(config_dir)
router = LXMF.LXMRouter(storagepath=os.path.join(config_dir, "lxmf"))
identity = RNS.Identity()
destination = router.register_delivery_identity(identity, display_name="mtu peer")


def link_established(link):
    router.delivery_link_established(link)
    print(f"link_mtu {link.get_mtu()}", flush=True)


destination.set_link_established_callback(link_established)


def delivered(message):
    attachments = (message.fields or {}).get(LXMF.FIELD_FILE_ATTACHMENTS) or []
    print(f"delivered {sum(len(a[1]) for a in attachments)}", flush=True)


router.register_delivery_callback(delivered)
print(f"ready {destination.hash.hex()} {identity.get_public_key().hex()}", flush=True)


def announce():
    while True:
        router.announce(destination.hash)
        time.sleep(1)


threading.Thread(target=announce, daemon=True).start()
sys.stdin.read()
