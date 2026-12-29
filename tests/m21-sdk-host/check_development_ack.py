"""Exercise the external development SDK sample's inherited stream on the host."""

import socket
import subprocess
import sys
from pathlib import Path


def check_ack(executable: Path, reply: bytes, expect_success: bool) -> bytes:
    supervisor, sample = socket.socketpair()
    with supervisor, sample:
        supervisor.settimeout(5)
        with subprocess.Popen(
            ["/bin/sh", "-c", 'exec 3<&"$1"; exec "$2"', "m21-host", str(sample.fileno()), executable],
            pass_fds=(sample.fileno(),),
            stderr=subprocess.PIPE,
        ) as child:
            sample.close()
            try:
                # The SDK sample writes its eight-byte application ID before waiting for the reply.
                with supervisor.makefile("rb") as reader:
                    identity = reader.read(8)
                if len(identity) != 8 or not any(identity):
                    raise RuntimeError("SDK sample did not present its application ID")
                if reply:
                    supervisor.sendall(reply)
                supervisor.shutdown(socket.SHUT_WR)
                _, error = child.communicate(timeout=5)
                if (child.returncode == 0) != expect_success:
                    raise RuntimeError(f"unexpected SDK sample exit for {reply.hex()}: {error!r}")
                return identity
            finally:
                if child.poll() is None:
                    child.kill()


if __name__ == "__main__":
    sample_executable = Path(sys.argv[1]).resolve(strict=True)
    expected_id = check_ack(sample_executable, b"\x00", expect_success=True)
    for bad_reply in (b"\x7f", b""):
        if check_ack(sample_executable, bad_reply, expect_success=False) != expected_id:
            raise RuntimeError("SDK sample presented a different application ID")
    print("PASS SDK sample accepts its acknowledgment and rejects an invalid byte or EOF")
