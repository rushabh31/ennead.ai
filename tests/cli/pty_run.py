"""Run a command on a pseudo-terminal and answer its prompts.

    python3 pty_run.py [PROMPT ANSWER]... -- COMMAND [ARGS]...

Waits for each PROMPT to appear in the output before typing ANSWER and Enter, so hidden input is
typed only after the script turned echo off. Prints everything the command wrote and exits with
its exit code. Gives up after 20 s without output.
"""

import os
import pty
import select
import sys


def main() -> int:
    args = sys.argv[1:]
    split = args.index("--")
    pairs = args[:split]
    command = args[split + 1 :]
    steps = list(zip(pairs[0::2], pairs[1::2]))

    pid, fd = pty.fork()
    if pid == 0:
        os.execvp(command[0], command)

    seen = b""
    out = bytearray()
    while True:
        if steps and steps[0][0].encode() in seen:
            prompt, answer = steps.pop(0)
            seen = seen[seen.index(prompt.encode()) + len(prompt) :]
            os.write(fd, answer.encode() + b"\r")
            continue
        ready, _, _ = select.select([fd], [], [], 20)
        if not ready:
            sys.stdout.write(out.decode(errors="replace"))
            sys.stdout.write("\n[pty_run: timed out waiting for output]\n")
            os.kill(pid, 9)
            return 124
        try:
            chunk = os.read(fd, 4096)
        except OSError:
            chunk = b""
        if not chunk:
            break
        seen += chunk
        out += chunk
    _, status = os.waitpid(pid, 0)
    sys.stdout.write(out.decode(errors="replace"))
    return os.waitstatus_to_exitcode(status)


if __name__ == "__main__":
    sys.exit(main())
