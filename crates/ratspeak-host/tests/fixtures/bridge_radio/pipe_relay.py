"""A PipeInterface's other end over one TCP connection, as `nc` is, on every OS.

Usage: pipe_relay.py listen|connect <port>. Exits when either side closes;
the PipeInterface respawns it.
"""
import os
import socket
import sys
import threading

mode, port = sys.argv[1], int(sys.argv[2])
if mode == "listen":
    server = socket.socket()
    server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    server.bind(("127.0.0.1", port))
    server.listen(1)
    conn, _ = server.accept()
    server.close()
else:
    conn = socket.create_connection(("127.0.0.1", port))


def downstream():
    while True:
        data = conn.recv(65536)
        if not data:
            break
        sys.stdout.buffer.write(data)
        sys.stdout.buffer.flush()
    os._exit(0)


threading.Thread(target=downstream, daemon=True).start()
while True:
    data = sys.stdin.buffer.read1(65536)
    if not data:
        break
    conn.sendall(data)
os._exit(0)
