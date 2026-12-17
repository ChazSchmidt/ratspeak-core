"""An upstream LXMF peer whose Reticulum enforces link request stamps.

Usage: enforcing_lxmf_peer.py <config_dir> <port>
Prints "ready <delivery hash> <public key>" once listening, announces its
delivery destination every second, and prints "delivered <content>" per message.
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
LINK_COST = 8
os.makedirs(config_dir, exist_ok=True)
with open(os.path.join(config_dir, "config"), "w") as f:
    f.write(f"""[reticulum]
  enable_transport = no
  share_instance = no

[stamps]
  enforce_stamps = yes
  # Announces carry the link cost only with destination stamps (Destination.py:348).
  stamp_destinations = yes
  destination_cost = 4
  destination_value = 4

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
assert RNS.Transport.LR_STAMPS_ENFORCED
router = LXMF.LXMRouter(storagepath=os.path.join(config_dir, "lxmf"))
identity = RNS.Identity()
destination = router.register_delivery_identity(identity, display_name="enforcing peer")
# Above LXMF's 3.25, which an unstamped key meets one time in ten.
destination.set_link_cost(LINK_COST)
router.register_delivery_callback(lambda m: print(f"delivered {m.content_as_string()}", flush=True))
print(f"ready {destination.hash.hex()} {identity.get_public_key().hex()}", flush=True)


def announce():
    while True:
        router.announce(destination.hash)
        time.sleep(1)


threading.Thread(target=announce, daemon=True).start()
sys.stdin.read()
