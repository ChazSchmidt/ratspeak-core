"""An upstream Reticulum node that enforces announce stamps.

Usage: enforcing_node.py <config_dir> <destination_cost>
Listens on a free loopback port, prints "ready <port>", then one JSON line per accepted announce.
"""
import json
import os
import sys

here = os.path.dirname(os.path.abspath(__file__))
workspace = os.path.abspath(os.path.join(here, "..", "..", "..", "..", "..", ".."))
upstream = os.environ.get("RATSPEAK_UPSTREAM_RETICULUM_DIR") or os.path.join(
    workspace, "upstream", "Reticulum"
)
sys.path.insert(0, upstream)

import RNS  # noqa: E402

assert RNS.__version__ == os.environ.get("RATSPEAK_UPSTREAM_RNS_VERSION", "1.6.2"), RNS.__version__

config_dir, cost = sys.argv[1], float(sys.argv[2])
os.makedirs(config_dir, exist_ok=True)
with open(os.path.join(config_dir, "config"), "w") as f:
    f.write(f"""[reticulum]
  enable_transport = no
  share_instance = no

[stamps]
  enforce_stamps = yes
  destination_cost = {cost}

[logging]
  loglevel = 2

[interfaces]
  [[rust]]
    type = TCPServerInterface
    enabled = yes
    listen_ip = 127.0.0.1
    listen_port = 0
    # Every announce arrives in one burst from a new interface.
    ingress_control = no
""")


class Handler:
    aspect_filter = None
    receive_path_responses = True

    def received_announce(self, destination_hash, announced_identity, app_data):
        print(json.dumps({
            "destination": destination_hash.hex(),
            "stamp_value": RNS.Identity.recall_stamp_value(destination_hash),
            "link_cost": RNS.Identity.recall_link_cost(destination_hash),
        }), flush=True)


RNS.Reticulum(config_dir)
RNS.Transport.register_announce_handler(Handler())
port = next(i.server.server_address[1] for i in RNS.Transport.interfaces if getattr(i, "server", None))
print(f"ready {port}", flush=True)
sys.stdin.read()
