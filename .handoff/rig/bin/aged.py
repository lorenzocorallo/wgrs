import os, pty, sys, time
pid, fd = pty.fork()
if pid == 0: os.execvp("age", ["age", "-d", "-o", "/tmp/x.zip", sys.argv[1]])
seen=b""
while b"passphrase" not in seen: seen += os.read(fd, 4096)
time.sleep(0.3); os.write(fd, b"correct horse\n")
try:
    while True: seen += os.read(fd, 4096)
except OSError: pass
print("age exit", os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]))
