#!/usr/bin/env python3
"""callgrind.py <config.json> <engine> <page> <n> <out>: every instruction of n warm requests to one worker, by function.

The worker runs under valgrind from the start, answers 30 requests uncounted, then n with callgrind's counting on. The
counts are in <out>.<pid>.1 (callgrind_annotate reads it; divide by n). PHP's worker is php-fpm's child.
"""
import json, os, signal, subprocess, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import pages

config = json.load(open(sys.argv[1]))
name, page, n, out = sys.argv[2], sys.argv[3], int(sys.argv[4]), os.path.abspath(sys.argv[5])
engine = dict(next(e for e in config["engines"] if e["name"] == name))
pipe = os.path.join(config["folder"], "tmp", "vgdb")
engine["wrap"] = ["valgrind", "--tool=callgrind", "--instr-atstart=no", "--trace-children=yes", f"--vgdb-prefix={pipe}", f"--callgrind-out-file={out}.%p"]
site, path, script = pages.ALL[page]
pages.reset(config["folder"], site)
server = pages.KINDS[engine["kind"]](engine, config["folder"], site, config["core"])
# (The user's name is in the pipe's; php-fpm's child has its environment overwritten, so valgrind knows none there.)
seen = {k: v for k, v in os.environ.items() if engine["kind"] != "fpm" or k not in ("USER", "LOGNAME")}
control = lambda *what: subprocess.run(["vgdb", f"--vgdb-prefix={pipe}", f"--pid={server.pid}", *what], check=True, stdout=subprocess.DEVNULL, env=seen)
try:
    statuses = {server.get(site, path, script)[0] for _ in range(30)}
    control("instrumentation", "on")
    statuses |= {server.get(site, path, script)[0] for _ in range(n)}
    control("dump")
    control("instrumentation", "off")
    print(name, page, "statuses", statuses, "pid", server.pid)
finally:
    server.proc.send_signal(signal.SIGTERM)
    server.proc.wait(120)
