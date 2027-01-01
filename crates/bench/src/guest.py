# vmcraft's speed checks, run inside a Linux guest (PERF.6).
#
# python3 guest.py all HOST PORT [NAME HOST PORT ...]
# python3 guest.py net NAME HOST PORT
# python3 guest.py cpu
#
# Prints one line per measurement, "BENCH <name> <value>", each the median of three
# tries. CPU and disk need nothing but Python 3; the network checks connect to the
# server `bench serve` runs on the host (HOST and PORT as the guest reaches it; NAME
# names the network in the results). The same script runs in a guest of any VM software,
# so a manual comparison measures exactly the same work.

import hashlib
import mmap
import os
import random
import socket
import statistics
import sys
import time


def out(name, value):
    print("BENCH %s %.1f" % (name, value), flush=True)


def median(measure):
    return statistics.median([measure() for _ in range(3)])


def cpu():
    data = b"\x5a" * (1 << 20)

    def sha256():
        digest = hashlib.sha256()
        start = time.perf_counter()
        blocks = 0
        while time.perf_counter() - start < 2:
            digest.update(data)
            blocks += 1
        return blocks / (time.perf_counter() - start)

    def python_ops():
        count = 3_000_000
        start = time.perf_counter()
        x = 0
        for i in range(count):
            x = (x * 31 + i) & 0xFFFFFFFF
        return count / 1e6 / (time.perf_counter() - start)

    out("cpu_sha256_mibs", median(sha256))
    out("cpu_python_mops", median(python_ops))


SIZE = 1 << 30
BLOCK = 1 << 20
SMALL = 4096


def disk(path):
    # Direct I/O, so the guest's own cache doesn't hide the virtual disk.
    big = mmap.mmap(-1, BLOCK)
    big.write(os.urandom(BLOCK))
    small = mmap.mmap(-1, SMALL)
    small.write(os.urandom(SMALL))
    fd = os.open(path, os.O_RDWR | os.O_CREAT | getattr(os, "O_DIRECT", 0), 0o600)
    picks = random.Random(7)
    try:

        def seq_write():
            start = time.perf_counter()
            for i in range(SIZE // BLOCK):
                os.pwritev(fd, [big], i * BLOCK)
            os.fsync(fd)
            return SIZE / BLOCK / (time.perf_counter() - start)

        def seq_read():
            start = time.perf_counter()
            for i in range(SIZE // BLOCK):
                os.preadv(fd, [big], i * BLOCK)
            return SIZE / BLOCK / (time.perf_counter() - start)

        def random_io(write):
            def measure():
                start = time.perf_counter()
                done = 0
                while time.perf_counter() - start < 3:
                    for _ in range(256):
                        offset = picks.randrange(SIZE // SMALL) * SMALL
                        if write:
                            os.pwritev(fd, [small], offset)
                        else:
                            os.preadv(fd, [small], offset)
                    done += 256
                if write:
                    os.fsync(fd)
                return done / (time.perf_counter() - start)

            return measure

        seq_write()
        out("disk_seq_write_mibs", median(seq_write))
        out("disk_seq_read_mibs", median(seq_read))
        out("disk_rand_read_iops", median(random_io(False)))
        out("disk_rand_read_parallel_iops", median(lambda: parallel_reads(path)))
        out("disk_rand_write_iops", median(random_io(True)))
    finally:
        os.close(fd)
        os.unlink(path)


def parallel_reads(path):
    # One worker per processor, each reading 4 KiB at random with its own handle, so
    # the disk's queues (one per processor) are all busy at once (PERF.9).
    workers = os.cpu_count() or 1
    reader, writer = os.pipe()
    start = time.perf_counter()
    children = []
    for n in range(workers):
        child = os.fork()
        if child == 0:
            os.close(reader)
            done = 0
            try:
                fd = os.open(path, os.O_RDONLY | getattr(os, "O_DIRECT", 0))
                small = mmap.mmap(-1, SMALL)
                picks = random.Random(n)
                while time.perf_counter() - start < 3:
                    for _ in range(256):
                        os.preadv(fd, [small], picks.randrange(SIZE // SMALL) * SMALL)
                    done += 256
                os.close(fd)
            finally:
                os.write(writer, done.to_bytes(8, "big"))
                os._exit(0)
        children.append(child)
    os.close(writer)
    total = 0
    with os.fdopen(reader, "rb") as results:
        for _ in children:
            total += int.from_bytes(results.read(8), "big")
    for child in children:
        os.waitpid(child, 0)
    return total / (time.perf_counter() - start)


NET_BYTES = 256 << 20


def net(name, host, port):
    chunk = bytes(1 << 20)
    buffer = bytearray(1 << 20)

    def send():
        with socket.create_connection((host, port), timeout=60) as conn:
            conn.sendall(b"U" + NET_BYTES.to_bytes(8, "big"))
            start = time.perf_counter()
            for _ in range(NET_BYTES // len(chunk)):
                conn.sendall(chunk)
            conn.recv(1)
            return NET_BYTES / (1 << 20) / (time.perf_counter() - start)

    def receive():
        with socket.create_connection((host, port), timeout=60) as conn:
            conn.sendall(b"D" + NET_BYTES.to_bytes(8, "big"))
            start = time.perf_counter()
            got = 0
            while got < NET_BYTES:
                read = conn.recv_into(buffer)
                if read == 0:
                    raise OSError("the host closed the connection early")
                got += read
            return NET_BYTES / (1 << 20) / (time.perf_counter() - start)

    out("net_%s_send_mibs" % name, median(send))
    out("net_%s_receive_mibs" % name, median(receive))


def main(args):
    if args[:1] == ["cpu"]:
        cpu()
        return
    if args[:1] == ["net"] and len(args) == 4:
        net(args[1], args[2], int(args[3]))
        print("BENCH-END", flush=True)
        return
    if args[:1] != ["all"] or len(args) < 3:
        sys.exit("usage: guest.py cpu | net NAME HOST PORT | all HOST PORT [NAME HOST PORT ...]")
    cpu()
    disk("/var/tmp/vmcraft-bench.dat")
    net("nat", args[1], int(args[2]))
    rest = args[3:]
    while len(rest) >= 3:
        net(rest[0], rest[1], int(rest[2]))
        rest = rest[3:]
    print("BENCH-END", flush=True)


if __name__ == "__main__":
    main(sys.argv[1:])
