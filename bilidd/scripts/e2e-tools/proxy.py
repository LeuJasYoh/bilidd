#!/usr/bin/env python3
"""Minimal threaded HTTP proxy for local E2E tests (CONNECT tunnelling for HTTPS).

Standard library only, Python 3.10+.

Behaviour
---------
* Binds 127.0.0.1:<port> (--port 0 lets the OS pick a free port).
* Prints "READY <actual-port>" on stdout once listening, then serves forever.
* Every "CONNECT host:port" request is appended to the log file given by
  --log (one line per connection, flushed immediately, safe across threads)
  *before* the tunnel is established.
* Plain-HTTP absolute-URI requests (GET http://host/path) are forwarded with a
  minimal origin-form rewrite; unsupported requests get a 501.
* One thread per connection, so parallel downloads / parallel curl runs work.

Usage
-----
    python proxy.py --port 0 --log bilidd/scripts/e2e-tools/proxy.log

The log line format is::

    <ISO-8601 local timestamp with offset> CONNECT host:port

e.g. 2026-12-06T10:47:50+08:00 CONNECT www.bilibili.com:443
"""

from __future__ import annotations

import argparse
import datetime
import os
import select
import socket
import socketserver
import sys
import threading

BUFFER_SIZE = 64 * 1024
MAX_HEADER_BYTES = 256 * 1024
RELAY_IDLE_POLL = 1.0  # seconds; select() wakeup interval for open tunnels
LISTEN_HOST = "127.0.0.1"

CRLF = bytes((13, 10))
HTTP_HEADER_END = CRLF + CRLF
CONNECT_ESTABLISHED = b"HTTP/1.1 200 Connection Established" + HTTP_HEADER_END


def _timestamp() -> str:
    """Local wall-clock time in ISO 8601 with UTC offset (second precision)."""
    return datetime.datetime.now(datetime.timezone.utc).astimezone().isoformat(
        timespec="seconds"
    )


def _split_host_port(value: str, default_port: int) -> tuple[str, int]:
    """Split host:port (bracket-aware for IPv6). Raises ValueError on bad port."""
    value = value.strip()
    if value.startswith("["):  # IPv6 literal like [::1]:443
        host, _, rest = value[1:].partition("]")
        if rest.startswith(":") and rest[1:]:
            return host, int(rest[1:])
        return host, default_port
    host, sep, port_text = value.rpartition(":")
    if not sep:
        return value, default_port
    if not port_text:
        return host, default_port
    return host, int(port_text)


def _close(sock: socket.socket | None) -> None:
    if sock is None:
        return
    try:
        sock.close()
    except OSError:
        pass


class ConnectionLog:
    """Thread-safe append-only logger; every line is flushed to disk at once."""

    def __init__(self, path: str | None) -> None:
        self.path = path
        self._lock = threading.Lock()
        self._handle = None
        if path:
            directory = os.path.dirname(os.path.abspath(path))
            if directory:
                os.makedirs(directory, exist_ok=True)
            # append mode keeps history; explicit flush in write()
            self._handle = open(path, "a", encoding="utf-8", buffering=1)

    def write(self, message: str) -> None:
        line = f"{_timestamp()} {message}"
        with self._lock:
            if self._handle is not None:
                self._handle.write(line + chr(10))
                self._handle.flush()
            else:
                print(line, file=sys.stderr, flush=True)

    def close(self) -> None:
        with self._lock:
            if self._handle is not None:
                try:
                    self._handle.close()
                finally:
                    self._handle = None


class ProxyServer(socketserver.ThreadingTCPServer):
    """Threaded proxy server: one thread per client connection."""

    allow_reuse_address = True
    daemon_threads = True
    request_queue_size = 128

    def __init__(
        self,
        address: tuple[str, int],
        handler: type[socketserver.BaseRequestHandler],
        log: ConnectionLog,
    ) -> None:
        self.log_writer = log
        super().__init__(address, handler)

    def log(self, message: str) -> None:
        self.log_writer.write(message)

    def handle_error(self, request, client_address) -> None:
        # A bug in one connection must never take the proxy down.
        exc = sys.exc_info()[1]
        try:
            self.log(f"ERROR {client_address[0]}:{client_address[1]} {exc!r}")
        except Exception:  # noqa: BLE001 - logging must not cascade
            pass


class ProxyHandler(socketserver.BaseRequestHandler):
    """Handle one client connection: CONNECT tunnel or plain HTTP forward."""

    server: ProxyServer

    def handle(self) -> None:
        try:
            self._dispatch()
        except (OSError, ValueError) as exc:
            self.server.log(f"ERROR {self.client_address[0]} {exc}")
        except Exception as exc:  # noqa: BLE001 - a test helper must never crash
            self.server.log(f"ERROR {self.client_address[0]} {exc!r}")

    # -- request dispatch ---------------------------------------------------
    def _dispatch(self) -> None:
        client: socket.socket = self.request
        client.settimeout(30.0)
        head, leftover = self._read_head(client)
        if head is None:
            return  # client closed / header too large: nothing to proxy
        lines = head.split(CRLF)
        try:
            request_line = lines[0].decode("latin-1")
            method, target, version = request_line.split()
        except ValueError:
            self._send_error(client, 400, "Bad Request")
            return

        method = method.upper()
        if method == "CONNECT":
            self._handle_connect(client, target, leftover)
        elif target.lower().startswith("http://"):
            self._handle_http(client, method, target, version, lines[1:], leftover)
        else:
            self.server.log(f"{method} {target} -> 501")
            self._send_error(client, 501, "Not Implemented")

    @staticmethod
    def _read_head(client: socket.socket) -> tuple[bytes | None, bytes]:
        """Read through the end of the HTTP header block.

        Returns (head_bytes, leftover_bytes); head is None if the client closed
        before a complete header arrived.
        """
        data = b""
        while HTTP_HEADER_END not in data:
            if len(data) > MAX_HEADER_BYTES:
                return None, b""
            try:
                chunk = client.recv(BUFFER_SIZE)
            except OSError:
                return None, b""
            if not chunk:
                return None, b""
            data += chunk
        head, _, leftover = data.partition(HTTP_HEADER_END)
        return head, leftover

    # -- CONNECT (HTTPS tunnel) --------------------------------------------
    def _handle_connect(self, client: socket.socket, target: str, leftover: bytes) -> None:
        self.server.log(f"CONNECT {target}")
        try:
            host, port = _split_host_port(target, 443)
            remote = socket.create_connection((host, port), timeout=30.0)
        except (OSError, ValueError) as exc:
            self.server.log(f"ERROR CONNECT {target} {exc}")
            self._send_error(client, 502, "Bad Gateway")
            return

        try:
            client.sendall(CONNECT_ESTABLISHED)
            if leftover:  # client pipelined bytes before reading the 200
                remote.sendall(leftover)
            self._relay(client, remote)
        except OSError as exc:
            self.server.log(f"ERROR tunnel {target} {exc}")
        finally:
            _close(remote)

    # -- plain HTTP absolute-URI forwarding ---------------------------------
    def _handle_http(
        self,
        client: socket.socket,
        method: str,
        target: str,
        version: str,
        header_lines: list[bytes],
        leftover: bytes,
    ) -> None:
        self.server.log(f"{method} {target}")
        try:
            rest = target[len("http://") :]
            hostport, sep, path = rest.partition("/")
            path = "/" + path if sep else "/"
            host, port = _split_host_port(hostport, 80)
            remote = socket.create_connection((host, port), timeout=30.0)
        except (OSError, ValueError) as exc:
            self.server.log(f"ERROR {method} {target} {exc}")
            self._send_error(client, 502, "Bad Gateway")
            return

        try:
            forwarded: list[bytes] = []
            for line in header_lines:
                name = line.split(b":", 1)[0].strip().lower()
                if name in (
                    b"proxy-connection",
                    b"connection",
                    b"keep-alive",
                    b"proxy-authorization",
                ):
                    continue
                forwarded.append(line)
            forwarded.append(b"Connection: close")
            request = (
                f"{method} {path} {version}".encode("latin-1")
                + CRLF
                + CRLF.join(forwarded)
                + HTTP_HEADER_END
                + leftover
            )
            remote.sendall(request)
            self._relay(client, remote)
        except OSError as exc:
            self.server.log(f"ERROR {method} {target} {exc}")
        finally:
            _close(remote)

    # -- byte pump ----------------------------------------------------------
    @staticmethod
    def _relay(client: socket.socket, remote: socket.socket) -> None:
        """Pump bytes both ways until either side closes (or an error occurs)."""
        client.settimeout(None)
        remote.settimeout(None)
        peers = {client: remote, remote: client}
        active = [client, remote]
        while active:
            try:
                readable, _, _ = select.select(active, [], [], RELAY_IDLE_POLL)
            except (OSError, ValueError):
                return
            for source in readable:
                try:
                    chunk = source.recv(BUFFER_SIZE)
                except OSError:
                    return
                if not chunk:
                    return  # either side closed the tunnel
                try:
                    peers[source].sendall(chunk)
                except OSError:
                    return

    # -- helpers ------------------------------------------------------------
    @staticmethod
    def _send_error(client: socket.socket, code: int, reason: str) -> None:
        body = f"{code} {reason}".encode("ascii") + CRLF
        head_lines = [
            f"HTTP/1.1 {code} {reason}",
            "Content-Type: text/plain; charset=utf-8",
            f"Content-Length: {len(body)}",
            "Connection: close",
            "",
        ]
        response = CRLF.join(line.encode("ascii") for line in head_lines) + CRLF + body
        try:
            client.sendall(response)
        except OSError:
            pass


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Minimal threaded CONNECT proxy for local E2E tests.",
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument(
        "--port",
        type=int,
        default=0,
        help="TCP port to listen on (127.0.0.1); 0 (default) picks a free port",
    )
    parser.add_argument(
        "--log",
        metavar="PATH",
        default=None,
        help="append one line per proxied request to this file, flushed immediately",
    )
    args = parser.parse_args(argv)

    log = ConnectionLog(args.log)
    try:
        server = ProxyServer((LISTEN_HOST, args.port), ProxyHandler, log)
    except OSError as exc:
        log.write(f"ERROR cannot bind {LISTEN_HOST}:{args.port} {exc}")
        print(f"ERROR cannot bind {LISTEN_HOST}:{args.port}: {exc}", file=sys.stderr, flush=True)
        log.close()
        return 1

    actual_port = server.server_address[1]
    log.write(f"LISTEN {LISTEN_HOST}:{actual_port}")
    print(f"READY {actual_port}", flush=True)

    try:
        server.serve_forever(poll_interval=0.2)
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
        log.write(f"STOP {LISTEN_HOST}:{actual_port}")
        log.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
