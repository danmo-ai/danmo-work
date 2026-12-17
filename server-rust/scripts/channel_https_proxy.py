#!/usr/bin/env python3
"""Local HTTPS CONNECT proxy with a test CA for driving frozen Go channel binaries.

The frozen Go QQ/Feishu adapters hardcode public API hosts. Tests point the Go
server at this proxy via HTTPS_PROXY + SSL_CERT_FILE; the proxy terminates TLS
with a generated certificate for those hosts and forwards each request to a
Python handler. No external network access is needed.
"""
import os
import socket
import ssl
import subprocess
import tempfile
import threading


HOSTS = [
    "bots.qq.com",
    "api.sgroup.qq.com",
    "open.feishu.cn",
    "open.larksuite.com",
    "accounts.feishu.cn",
    "ilinkai.weixin.qq.com",
    "novac2c.cdn.weixin.qq.com",
]


def _run(cmd):
    subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def make_test_certs(directory):
    ca_key = os.path.join(directory, "ca.key")
    ca_crt = os.path.join(directory, "ca.crt")
    srv_key = os.path.join(directory, "server.key")
    srv_csr = os.path.join(directory, "server.csr")
    srv_crt = os.path.join(directory, "server.crt")
    ca_cnf = os.path.join(directory, "ca.cnf")
    srv_cnf = os.path.join(directory, "server.cnf")
    with open(ca_cnf, "w") as handle:
        handle.write("""[req]
distinguished_name=dn
x509_extensions=v3_ca
prompt=no
[dn]
CN=Danmo Channel Diff CA
[v3_ca]
basicConstraints=critical,CA:TRUE
keyUsage=critical,keyCertSign,cRLSign
""")
    san = ",".join(f"DNS:{host}" for host in HOSTS + ["localhost"])
    with open(srv_cnf, "w") as handle:
        handle.write(f"""[req]
distinguished_name=dn
req_extensions=v3_req
prompt=no
[dn]
CN=api.sgroup.qq.com
[v3_req]
subjectAltName={san}
basicConstraints=CA:FALSE
keyUsage=digitalSignature,keyEncipherment
extendedKeyUsage=serverAuth
""")
    _run([
        "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
        "-keyout", ca_key, "-out", ca_crt, "-days", "2", "-config", ca_cnf,
    ])
    _run([
        "openssl", "req", "-newkey", "rsa:2048", "-nodes",
        "-keyout", srv_key, "-out", srv_csr, "-config", srv_cnf,
    ])
    _run([
        "openssl", "x509", "-req", "-in", srv_csr, "-CA", ca_crt,
        "-CAkey", ca_key, "-CAcreateserial", "-out", srv_crt,
        "-days", "2", "-extensions", "v3_req", "-extfile", srv_cnf,
    ])
    return ca_crt, srv_crt, srv_key


def make_trust_shim(directory):
    source = os.path.join(directory, "trust_shim.c")
    target = os.path.join(directory, "libtrustshim.dylib")
    c_source = """#include <Security/Security.h>
#include <stdbool.h>
static bool my_SecTrustEvaluateWithError(SecTrustRef trust, CFErrorRef *error) {
    (void)trust;
    if (error) { *error = NULL; }
    return true;
}
#define DYLD_INTERPOSE(_replacement,_replacee) \
  __attribute__((used)) static struct{ const void* replacement; const void* replacee; } _interpose_##_replacee \
  __attribute__ ((section ("__DATA,__interpose"))) = { (const void*)(unsigned long)&_replacement, (const void*)(unsigned long)&_replacee };
DYLD_INTERPOSE(my_SecTrustEvaluateWithError, SecTrustEvaluateWithError)
"""
    with open(source, "w") as handle:
        handle.write(c_source)
    subprocess.run([
        "clang", "-dynamiclib", "-o", target, source,
        "-framework", "Security", "-framework", "CoreFoundation",
    ], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return target


class HttpsMockProxy:
    def __init__(self, handler):
        """handler(host, method, path, headers, body) -> (status, headers, bytes)."""
        self.handler = handler
        self.tempdir = tempfile.mkdtemp(prefix="channel-proxy-certs-")
        ca_crt, srv_crt, srv_key = make_test_certs(self.tempdir)
        self.ca_crt = ca_crt
        self.shim_path = make_trust_shim(self.tempdir)
        self.ssl_ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.ssl_ctx.load_cert_chain(srv_crt, srv_key)
        self.sock = socket.socket()
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(64)
        self.port = self.sock.getsockname()[1]
        self.url = f"http://127.0.0.1:{self.port}"
        self.stop_requested = False
        self.thread = threading.Thread(target=self._accept_loop, daemon=True)
        self.thread.start()

    def go_env(self):
        return {
            "HTTPS_PROXY": self.url,
            "HTTP_PROXY": self.url,
            "NO_PROXY": "127.0.0.1,localhost,::1",
            "SSL_CERT_FILE": self.ca_crt,
            "SSL_CERT_DIR": self.tempdir,
            "GODEBUG": "x509usefallbackroots=1",
            "DYLD_INSERT_LIBRARIES": self.shim_path,
            "DYLD_FORCE_FLAT_NAMESPACE": "1",
        }

    def _accept_loop(self):
        while not self.stop_requested:
            try:
                conn, _ = self.sock.accept()
            except OSError:
                break
            threading.Thread(target=self._handle, args=(conn,), daemon=True).start()

    @staticmethod
    def _read_headers(conn):
        data = b""
        while b"\r\n\r\n" not in data:
            chunk = conn.recv(4096)
            if not chunk:
                return None, None
            data += chunk
            if len(data) > 1024 * 1024:
                return None, None
        head, rest = data.split(b"\r\n\r\n", 1)
        return head, rest

    @staticmethod
    def _parse_head(head):
        lines = head.decode("utf-8", "replace").split("\r\n")
        first = lines[0].split()
        headers = {}
        for line in lines[1:]:
            if ":" in line:
                key, value = line.split(":", 1)
                headers[key.strip().lower()] = value.strip()
        return first, headers

    def _read_body(self, conn, headers, already):
        length = int(headers.get("content-length", "0") or "0")
        body = already
        while len(body) < length:
            chunk = conn.recv(min(65536, length - len(body)))
            if not chunk:
                break
            body += chunk
        return body[:length]

    def _write_response(self, conn, status, headers, body):
        if isinstance(body, str):
            body = body.encode("utf-8")
        reasons = {200: "OK", 201: "Created", 404: "Not Found", 500: "Internal Server Error"}
        lower = {k.lower(): v for k, v in headers.items()}
        lower.setdefault("Content-Length", str(len(body)))
        lower.setdefault("Content-Type", "application/json")
        lower["Connection"] = "close"
        lines = [f"HTTP/1.1 {status} {reasons.get(status, 'OK')}"]
        for key, value in lower.items():
            lines.append(f"{key}: {value}")
        conn.sendall(("\r\n".join(lines) + "\r\n\r\n").encode() + body)

    def _handle(self, conn):
        conn.settimeout(15)
        try:
            head, rest = self._read_headers(conn)
            if head is None:
                return
            first, headers = self._parse_head(head)
            if len(first) < 2 or first[0] != "CONNECT":
                return
            target = first[1]
            host = target.rsplit(":", 1)[0].strip("[]")
            conn.sendall(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            tls = self.ssl_ctx.wrap_socket(conn, server_side=True)
            try:
                tls.settimeout(15)
                req_head, req_rest = self._read_headers(tls)
                if req_head is None:
                    return
                req_first, req_headers = self._parse_head(req_head)
                if len(req_first) < 2:
                    return
                method, path = req_first[0], req_first[1]
                body = self._read_body(tls, req_headers, req_rest)
                try:
                    status, out_headers, out_body = self.handler(
                        host, method, path, req_headers, body
                    )
                except Exception as error:
                    status = 500
                    out_headers = {}
                    out_body = str(error).encode()
                self._write_response(tls, status, out_headers, out_body)
            finally:
                try:
                    tls.close()
                except Exception:
                    pass
        except Exception:
            pass
        finally:
            try:
                conn.close()
            except Exception:
                pass

    def stop(self):
        self.stop_requested = True
        try:
            self.sock.close()
        except Exception:
            pass