#!/usr/bin/env python3
"""Boots an Oscairn QEMU image with a network card and checks HTTPS package fetching in it (RFC 0039 step 1).

The image's own engine, asked over its control socket (packages.list), fetches from an HTTPS server
beside QEMU, with the image's libcurl, TLS library, CA bundle and clock. A test authority is made for
the run and added to the bundle in the guest, whose disk is a snapshot: the image is not changed.
Passes when:
- a certificate from an authority the bundle lacks is refused, and the same one is accepted once the
  bundle has the authority, so the refusal was the bundle's;
- with the authority trusted, a wrong host name, an expired certificate and one not yet valid are refused;
- a server that accepts the connection and never answers ends the fetch;
- with the clock at 2020, as a device without one starts, nothing is fetched, and the error says why.
Refused means the job failed and no request reached the server. Accepted means its request did: the
server has no repository, so that job fails too, on the 404.

    https-test.py IMAGES_DIR OUTPUT_DIR
"""
import http.server
import json
import os
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time

import qemu_guest

HOST = "10.0.2.2"  # the machine QEMU runs on, as its user network gives it to the guest
NAME = "repository.test"
BUNDLE = "/etc/ssl/certs/ca-certificates.crt"


def openssl(*args):
    subprocess.run(["openssl", *args], check=True, capture_output=True)


def certificate(folder, name, *validity):
    """A certificate for NAME from the test authority; returns its file and its key's."""
    key, csr, pem, ext = (os.path.join(folder, f"{name}.{e}") for e in ("key", "csr", "pem", "ext"))
    openssl("req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", f"/CN={NAME}", "-keyout", key, "-out", csr)
    with open(ext, "w") as f:
        f.write(f"subjectAltName=DNS:{NAME}\nextendedKeyUsage=serverAuth\n")
    openssl("x509", "-req", *validity, "-in", csr, "-CA", os.path.join(folder, "ca.pem"), "-CAkey", os.path.join(folder, "ca.key"), "-extfile", ext, "-out", pem)
    return pem, key


def serve(cert, key, log):
    """An HTTPS server that logs each request and answers 404; returns its port."""
    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            log.append(self.path)
            self.send_error(404)

        def log_message(self, *args):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, key)
    # The handshake in the connection's own thread: a refused one ends that thread alone.
    server.socket = context.wrap_socket(server.socket, server_side=True, do_handshake_on_connect=False)
    server.handle_error = lambda *args: None
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server.server_address[1]


def ask(guest, method, params):
    request = json.dumps({"jsonrpc": "2.0", "id": 2, "method": method, "params": params})
    output = guest.run("/tmp/control-request /run/oscairn/engine.sock '{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"session.hello\"}' "
                       f"'{request}'")
    answers = [line for line in output.splitlines() if line.startswith("{") and '"id":2' in line]
    if not answers or "result" not in json.loads(answers[-1]):
        raise RuntimeError(f"{method}: {output}")
    return json.loads(answers[-1])["result"]


def fetch(guest, url):
    """Lists the repository at url in the guest's engine; the ended job's error."""
    job = ask(guest, "packages.list", {"source": url})["job"]
    end = time.time() + 120
    while time.time() < end:
        state = ask(guest, "packages.job", {"job": job})
        if state["state"] != "running":
            return state["error"]
        time.sleep(1)
    raise TimeoutError(f"the fetch of {url} never ended")


def checks(guest, folder):
    """Yields (what, whether it holds, the engine's error)."""
    openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=Oscairn test authority", "-addext", "basicConstraints=critical,CA:TRUE",
            "-addext", "keyUsage=critical,keyCertSign", "-keyout", os.path.join(folder, "ca.key"), "-out", os.path.join(folder, "ca.pem"))
    log = []
    good = serve(*certificate(folder, "good", "-days", "2"), log)
    past = serve(*certificate(folder, "past", "-not_before", "20260101000000Z", "-not_after", "20260102000000Z"), log)
    future = serve(*certificate(folder, "future", "-not_before", "20900101000000Z", "-not_after", "20910101000000Z"), log)
    silent = socket.create_server(("127.0.0.1", 0))

    def case(what, name, port, reaches, says="cannot reach"):
        log.clear()
        error = fetch(guest, f"https://{name}:{port}/")
        return what, (log[:1] == ["/repository.json"] and "404" in error) if reaches else (not log and says in error), error

    guest.run(f"ip link set eth0 up; ip addr add 10.0.2.15/24 dev eth0; echo '{HOST} {NAME} other.test' >> /etc/hosts")
    yield case("an authority the image does not trust is refused", NAME, good, False)
    with open(os.path.join(folder, "ca.pem")) as f:
        guest.run(f"cat >> {BUNDLE} << 'EOF'\n{f.read()}EOF")
    yield case("a trusted certificate is accepted", NAME, good, True)
    yield case("a certificate for another host name is refused", "other.test", good, False)
    yield case("an expired certificate is refused", NAME, past, False)
    yield case("a certificate not yet valid is refused", NAME, future, False)
    yield case("a server that never answers ends the fetch", NAME, silent.getsockname()[1], False)
    guest.run("date -s '2020-01-01 00:00:00'")
    yield case("with the time unknown nothing is fetched", NAME, good, False, "does not know the time")


def main():
    images, out = sys.argv[1:3]
    os.makedirs(out, exist_ok=True)
    with tempfile.TemporaryDirectory() as folder, open(os.path.join(out, "console.log"), "w") as console:
        serial = os.path.join(folder, "serial.sock")
        qemu = subprocess.Popen([
            "qemu-system-aarch64", "-M", "virt", "-cpu", "cortex-a76", "-smp", "4", "-m", "2048",
            "-kernel", os.path.join(images, "Image"), "-append", qemu_guest.cmdline(images),
            "-drive", f"file={os.path.join(images, 'rootfs.ext4')},if=none,format=raw,id=hd0,snapshot=on",
            "-device", "virtio-blk-device,drive=hd0",
            "-netdev", "user,id=net0", "-device", "virtio-net-pci,netdev=net0,romfile=",
            "-display", "none",
            "-chardev", f"socket,id=s0,path={serial},server=on,wait=off", "-serial", "chardev:s0", "-monitor", "none",
        ])
        try:
            guest = qemu_guest.Console(serial, console)
            guest.wait_for("oscairn-session: engine running", 600)
            guest.login()
            guest.install_client(images)
            failures = 0
            for what, ok, error in checks(guest, folder):
                print(f"{'ok' if ok else 'FAIL'}: {what}: {error}", flush=True)
                failures += not ok
        finally:
            qemu.kill()
            qemu.wait()
    print("FAIL" if failures else "PASS")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
