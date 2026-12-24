# Temporary. Reads a named pipe as the deck does, and says how far it gets: pipe-probe.py <sleep|poll> <close|cancel>
import os, select, sys, tempfile, threading, time

reader, ending = sys.argv[1:]
start = time.monotonic()
def log(text): print(f"{time.monotonic() - start:.3f} {text}", flush=True)

directory = tempfile.mkdtemp()
path = directory + "/pipe"
os.mkfifo(path)
fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK)

def write():
    writer = os.open(path, os.O_WRONLY)
    log("writer: open")
    data = bytes(60000)
    while data:
        data = data[os.write(writer, data):]
    log("writer: all written")
    time.sleep(1)
    os.close(writer)
    log("writer: closed")

writer = threading.Thread(target=write, daemon=True)
writer.start()
total, had_a_writer = 0, False
poller = select.poll()
poller.register(fd, select.POLLIN)
while time.monotonic() - start < 6:
    try:
        read = os.read(fd, 32768)
        total += len(read)
        if read: had_a_writer = True
        elif had_a_writer: log(f"reader: end after {total}"); break
    except BlockingIOError:
        had_a_writer = True
    if ending == "cancel" and total == 60000: log("reader: cancelled"); break
    if reader == "poll": poller.poll(50)
    else: time.sleep(0.005)
os.close(fd); log(f"reader: closed, {total} bytes")
os.unlink(path); log("unlinked")
os.rmdir(directory); log("done")
writer.join(3); log("writer still runs" if writer.is_alive() else "writer ended")
