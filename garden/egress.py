"""Fixed TLS routes for model CLIs. No TLS termination, open proxy or task DNS."""

import contextlib
import select
import socket
import socketserver
import tempfile
import threading
from pathlib import Path

HOSTS = {
    "codex": ("chatgpt.com", "auth.openai.com", "api.openai.com"),
    "claude": ("api.anthropic.com", "claude.ai", "platform.claude.com", "console.anthropic.com"),
}


def routes(provider):
    for index, name in enumerate(HOSTS[provider], 2):
        yield name, f"127.0.0.{index}", f"route-{index}"


class Forward(socketserver.BaseRequestHandler):
    def handle(self):
        try:
            self.request.settimeout(15)
            with self.server.dial() as remote:
                while True:
                    sockets, _, _ = select.select([self.request, remote], [], [], 155)
                    if not sockets:
                        return
                    for source in sockets:
                        data = source.recv(65536)
                        if not data:
                            return
                        target = remote if source is self.request else self.request
                        target.sendall(data)
        except OSError:
            return


class Local(socketserver.ThreadingTCPServer):
    daemon_threads = True
    allow_reuse_address = True


class Edge(socketserver.ThreadingUnixStreamServer):
    daemon_threads = True


def connect(path):
    client = socket.socket(socket.AF_UNIX)
    try:
        client.settimeout(15)
        client.connect(path)
        return client
    except OSError:
        client.close()
        raise


def listen(stack, server, dial):
    stack.enter_context(server)
    server.dial = dial
    thread = threading.Thread(target=server.serve_forever, args=(.05,), daemon=True)
    thread.start()
    stack.callback(server.shutdown)


@contextlib.contextmanager
def outbound(provider):
    """The broker chooses both endpoints. A client cannot supply a destination."""
    with tempfile.TemporaryDirectory(prefix="garden-") as directory, contextlib.ExitStack() as stack:
        flags = ["--mount", f"type=bind,src={directory},dst=/routes,readonly"]
        for name, address, path in routes(provider):
            server = Edge(str(Path(directory) / path), Forward)
            listen(stack, server, lambda name=name: socket.create_connection((name, 443), timeout=15))
            flags.append(f"--add-host={name}:{address}")
        yield flags


@contextlib.contextmanager
def loopback(provider):
    """Only the model container has the private route sockets."""
    with contextlib.ExitStack() as stack:
        for _, address, path in routes(provider):
            listen(stack, Local((address, 443), Forward), lambda path=path: connect("/routes/" + path))
        yield
