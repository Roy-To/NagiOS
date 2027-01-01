"""Run the isolated worker with the pinned model and separate inherited FDs."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import socket
import stat
import struct
import subprocess
import tomllib
from contextlib import contextmanager

TIMEOUT_SECONDS = 65
FRAME_BYTES = 128 * 1024


def read_exact(peer, length):
    result = bytearray()
    while len(result) < length:
        part = peer.recv(length - len(result))
        if not part:
            raise ValueError("worker closed before sending a complete frame")
        result.extend(part)
    return result


def read_reply(peer):
    length, = struct.unpack(">I", read_exact(peer, 4))
    if not 0 < length <= FRAME_BYTES:
        raise ValueError("worker sent an invalid frame length")
    reply = json.loads(read_exact(peer, length))
    if reply["version"] != 1 or reply["id"] != 1:
        raise ValueError("worker sent a reply for the wrong version or request")
    return reply["message"]


@contextmanager
def launch(worker, arguments, pass_fds):
    child = subprocess.Popen(
        [worker, *map(str, arguments)], pass_fds=pass_fds,
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    try:
        yield child
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()


def check_refusals(worker, inherited_socket, model, model_bytes):
    refused = (
        (inherited_socket, model_bytes),
        (inherited_socket, 0, model_bytes),
        (inherited_socket, inherited_socket, model_bytes),
        (inherited_socket, model, model_bytes - 1),
        (model, inherited_socket, model_bytes),
    )
    for index, arguments in enumerate(refused, start=1):
        with launch(worker, arguments, (inherited_socket, model)) as child:
            if child.wait(timeout=5) != 1:
                raise ValueError(f"worker did not reject invalid bootstrap {index}")
    return len(refused)


def request(worker, model_fd, model_bytes, prompt):
    peer, writer = socket.socketpair()
    with peer, writer:
        peer.settimeout(TIMEOUT_SECONDS)
        socket_fd = writer.fileno()
        with launch(worker, (socket_fd, model_fd, model_bytes),
                    (socket_fd, model_fd)) as child:
            writer.close()
            payload = json.dumps({
                "version": 1, "id": 1,
                "message": {"kind": "client", "body": {
                    "kind": "start", "body": prompt,
                }},
            }).encode()
            peer.sendall(struct.pack(">I", len(payload)) + payload)
            if read_reply(peer) != {"kind": "stage", "body": "loading_model"}:
                raise ValueError("worker did not start loading the verified model")
            terminal = read_reply(peer)
            if terminal["kind"] != "terminal":
                raise ValueError("worker did not return a terminal reply")
            peer.shutdown(socket.SHUT_WR)
            if peer.recv(1) or child.wait(timeout=5) != 0:
                raise ValueError("worker emitted extra bytes or exited unsuccessfully")
            return terminal["body"]


def check_worker(worker, model, pin):
    metadata = os.fstat(model.fileno())
    if not stat.S_ISREG(metadata.st_mode) or metadata.st_size != pin["size_bytes"]:
        raise ValueError("expected a regular file of the pinned model size")
    if hashlib.file_digest(model, "sha256").hexdigest() != pin["sha256"]:
        raise ValueError("opened model does not match the pinned digest")
    model.seek(0)
    model_fd = model.fileno()

    peer, writer = socket.socketpair()
    with peer, writer:
        rejected = check_refusals(worker, writer.fileno(), model_fd, metadata.st_size)

    prompt = "What is 7 plus 5? Give only the number."
    terminal = request(worker, model_fd, metadata.st_size, prompt)
    if terminal["kind"] != "measured_answer":
        raise ValueError("worker did not answer the synthetic prompt with a measured count")
    observation = terminal["body"]
    generated_tokens = observation["generated_tokens"]
    if type(generated_tokens) is not int or not 1 <= generated_tokens <= 64:
        raise ValueError("worker returned an invalid measured count")
    if observation["text"].strip() != "12":
        raise ValueError("worker did not return the direct arithmetic answer")
    answer_bytes = len(observation["text"].encode())

    overflow = request(worker, model_fd, metadata.st_size, " test" * 193)
    if overflow != {"kind": "failed", "body": "invalid_request"}:
        raise ValueError("worker did not reject a question over the model token bound")

    reserved = request(worker, model_fd, metadata.st_size, "What does the text <think> mean?")
    if reserved != {"kind": "failed", "body": "invalid_request"}:
        raise ValueError("worker did not reject a reserved model token in question text")

    long_answer = request(worker, model_fd, metadata.st_size,
                          "Write the numbers from one to eighty in words, one per line.")
    if long_answer != {"kind": "failed", "body": "output_too_large"}:
        raise ValueError("worker did not reject an answer cut off by the token limit")

    return {"scope": "isolated_host", "rejected_bootstraps": rejected,
            "rejected_token_overflow": True, "rejected_reserved_token": True,
            "rejected_truncated_answer": True,
            "answer_bytes": answer_bytes,
            "generated_tokens": generated_tokens, "model_sha256": pin["sha256"]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("worker", type=Path)
    parser.add_argument("model", type=Path)
    options = parser.parse_args()
    lock = Path(__file__).resolve().parents[3] / "third_party/models.lock"
    with lock.open("rb") as source:
        pin = tomllib.load(source)["models"]["granite_4_2_3b"]
    with options.model.open("rb") as model:
        result = check_worker(options.worker.resolve(), model, pin)
    print(json.dumps(result, sort_keys=True))


if __name__ == "__main__":
    main()
