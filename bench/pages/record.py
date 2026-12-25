#!/usr/bin/env python3
"""record.py <config.json> <engine> <page> <event> <n> <out>: perf record of n warm requests to one worker (after 30)."""
import json, os, signal, subprocess, sys, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import pages
config, name, page, event, n, out = json.load(open(sys.argv[1])), sys.argv[2], sys.argv[3], sys.argv[4], int(sys.argv[5]), sys.argv[6]
engine = next(e for e in config["engines"] if e["name"] == name)
site, path, script = pages.ALL[page]
pages.reset(config["folder"], site)
server = pages.KINDS[engine["kind"]](engine, config["folder"], site, config["core"])
try:
    for _ in range(30): server.get(site, path, script)
    perf = subprocess.Popen(["perf", "record", "-q", "-e", event, "-c", "200003", "-o", out, "-p", str(server.pid)])
    time.sleep(1)
    for _ in range(n): server.get(site, path, script)
    perf.send_signal(signal.SIGINT); perf.wait(30)
finally:
    server.stop()
