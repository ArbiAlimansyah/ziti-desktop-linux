#!/usr/bin/env python3
"""The network of the test: a DNS server with DNS64 and the hosts behind it.

It runs in its own network namespace and plays a phone hotspot with IPv6. For
each name under corp.test it returns a public IPv4 address and the NAT64 form
of it. Both addresses belong to this program, which answers HTTP requests with
BYPASS. A client that reads BYPASS went around the tunnel.

A second DNS server plays another VPN, and its address answers with VPN.
"""
import http.server
import socket
import socketserver
import struct
import sys
import threading

PUBLIC4 = "203.0.113.10"
PUBLIC6 = "64:ff9b::cb00:710a"
DNS_ADDRESS = "172.20.10.1"
VPN_PUBLIC4 = "203.0.113.20"
VPN_DNS_ADDRESS = "10.99.0.1"
LOG = sys.argv[1]
# Longer than the whole test, so a cached answer stays a threat.
TTL = 3600


def answer(query: bytes, vpn: bool) -> bytes:
    labels, pos = [], 12
    while query[pos]:
        labels.append(query[pos + 1:pos + 1 + query[pos]].decode())
        pos += query[pos] + 1
    question = query[12:pos + 5]
    kind = struct.unpack(">H", query[pos + 1:pos + 3])[0]
    name = ".".join(labels).lower()
    with open(LOG, "a") as log:
        log.write(f"{'vpn ' if vpn else ''}{kind} {name}\n")
    data = b""
    known = name == "corp.test" or name.endswith(".corp.test") or name == "plain.example"
    if known and kind == 1:
        data = socket.inet_pton(socket.AF_INET, VPN_PUBLIC4 if vpn else PUBLIC4)
    elif known and kind == 28 and not vpn:
        data = socket.inet_pton(socket.AF_INET6, PUBLIC6)
    flags = 0x8180 if known else 0x8183
    head = query[:2] + struct.pack(">HHHHH", flags, 1, 1 if data else 0, 0, 0)
    record = b"\xc0\x0c" + struct.pack(">HHIH", kind, 1, TTL, len(data)) + data if data else b""
    return head + question + record


class Dns(socketserver.BaseRequestHandler):
    def handle(self):
        query, sock = self.request
        vpn = self.server.server_address[0] == VPN_DNS_ADDRESS
        sock.sendto(answer(query, vpn), self.client_address)


class Web(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        vpn = self.connection.getsockname()[0] == VPN_PUBLIC4
        body = b"VPN\n" if vpn else b"BYPASS\n"
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


class Web6(http.server.ThreadingHTTPServer):
    address_family = socket.AF_INET6


servers = [
    socketserver.ThreadingUDPServer((DNS_ADDRESS, 53), Dns),
    socketserver.ThreadingUDPServer((VPN_DNS_ADDRESS, 53), Dns),
    http.server.ThreadingHTTPServer((PUBLIC4, 80), Web),
    http.server.ThreadingHTTPServer((VPN_PUBLIC4, 80), Web),
    Web6((PUBLIC6, 80), Web),
]
for server in servers[1:]:
    threading.Thread(target=server.serve_forever, daemon=True).start()
servers[0].serve_forever()
