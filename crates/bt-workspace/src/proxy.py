"""Worker-side HTTP and SOCKS5 listeners. The controller authorizes every dial.

Only the pipes of this Docker exec cross the network namespace. No host port,
socket, credential, or resolver configuration is mounted in the worker.
"""
import asyncio
import itertools
import socket
import struct
import sys
import urllib.parse

clients = {}
ids = itertools.count(1)
output = sys.stdout.buffer


def send(channel, payload):
    output.write(struct.pack("!II", channel, len(payload)) + payload)
    output.flush()


async def target(reader, writer):
    first = await reader.readexactly(1)
    if first == b"\x05":
        methods = await reader.readexactly((await reader.readexactly(1))[0])
        if 0 not in methods:
            raise ValueError()
        writer.write(b"\x05\x00")
        if await reader.readexactly(3) != b"\x05\x01\x00":
            raise ValueError()
        kind = await reader.readexactly(1)
        if kind == b"\x03":
            host = await reader.readexactly((await reader.readexactly(1))[0])
        elif kind == b"\x01":
            host = socket.inet_ntoa(await reader.readexactly(4)).encode()
        else:
            raise ValueError()
        port = int.from_bytes(await reader.readexactly(2), "big")
        return host + b":" + str(port).encode(), b"\x05\x00\x00\x01" + bytes(6), b""

    head = first + await reader.readuntil(b"\r\n\r\n")
    line, headers = head.split(b"\r\n", 1)
    method, address, version = line.split(b" ")
    if method == b"CONNECT":
        return address, b"HTTP/1.1 200 Connection established\r\n\r\n", b""
    url = urllib.parse.urlsplit(address)
    if url.scheme != b"http" or not url.hostname or url.username is not None:
        raise ValueError()
    address = url.hostname + b":" + str(url.port or 80).encode()
    path = urllib.parse.urlunsplit((b"", b"", url.path or b"/", url.query, b""))
    fields = [h for h in headers.split(b"\r\n") if h and not h.lower().startswith(
        (b"connection:", b"proxy-connection:", b"proxy-authorization:"))]
    request = b"\r\n".join([b" ".join([method, path, version]), *fields, b"Connection: close", b"", b""])
    return address, b"", request


async def accept(reader, writer):
    channel = None
    try:
        if len(clients) >= 24:
            return
        async with asyncio.timeout(15):
            address, reply, request = await target(reader, writer)
            if len(address) > 260:
                return
            ready = asyncio.get_running_loop().create_future()
            channel = next(ids)
            clients[channel] = (writer, ready, reply)
            send(channel, address)
            status = await ready
            if status != b"\x01":
                if reply.startswith(b"\x05"):
                    writer.write((b"\x05\x04" if status else b"\x05\x02") + b"\x00\x01" + bytes(6))
                else:
                    error = b"502 Bad Gateway" if status else b"403 Forbidden"
                    writer.write(b"HTTP/1.1 " + error + b"\r\nConnection: close\r\n\r\n")
                return
            if request:
                send(channel, request)
        while data := await reader.read(65536):
            send(channel, data)
    except (ValueError, OSError, EOFError, asyncio.LimitOverrunError):
        pass
    finally:
        if clients.pop(channel, None):
            send(channel, b"")
        writer.close()


async def run():
    pipe = asyncio.StreamReader()
    await asyncio.get_running_loop().connect_read_pipe(lambda: asyncio.StreamReaderProtocol(pipe), sys.stdin)
    async with await asyncio.start_server(accept, "127.0.0.1", 0) as server:
        output.write(struct.pack("!H", server.sockets[0].getsockname()[1]))
        output.flush()
        while True:
            channel, length = struct.unpack("!II", await pipe.readexactly(8))
            data = await pipe.readexactly(length)
            if channel not in clients:
                continue
            writer, ready, reply = clients[channel]
            if not ready.done():
                if data == b"\x01":
                    writer.write(reply)
                ready.set_result(data)
            elif ready.cancelled() or ready.result() != b"\x01":
                continue
            elif not data:
                writer.close()
            else:
                try:
                    writer.write(data)
                    await asyncio.wait_for(writer.drain(), 10)
                except OSError:
                    writer.close()


try:
    asyncio.run(run())
except (EOFError, BrokenPipeError):
    pass
