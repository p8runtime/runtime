#!/usr/bin/env python3
"""The page tests: WordPress and Laravel pages from one resident worker of each engine.

    pages.py <config.json> settle                once after setup.sh: the databases every run starts from
    pages.py <config.json> check               every engine's answer beside the first engine's (PHP's)
    pages.py <config.json> run    [page ...]     first and warm requests; numbers only where the answer is PHP's
    pages.py table <what run printed>            the results as Markdown tables

The config names the folder setup.sh made, the core to pin the worker to, and the engines, the reference first:
  {"folder": "...", "core": 3, "out": "...", "engines": [
    {"name": "php", "kind": "fpm", "bin": ".../php-fpm", "ini": {"opcache.jit": "disable"}},
    {"name": "p8",  "kind": "p8",  "bin": ".../p8"}]}

What is counted: user-mode cycles, instructions and branch misses, and CPU time (user and kernel), by `perf stat` on the
worker: PHP-FPM's one child, or the whole p8 process. So p8's numbers include reading and answering HTTP, and PHP's include
FastCGI but no web server. The client runs on other cores. Each request is a new connection to either.
"""
import hashlib, json, os, re, shutil, signal, socket, sqlite3, statistics, struct, subprocess, sys, tempfile, time

HOST = "pages.test"
# (perf shows every name with :u where only user mode may be counted; task-clock is all CPU time even so.)
EVENTS = ["task-clock:u", "cycles:u", "instructions:u", "branch-misses:u", "page-faults:u"]
WARMUP, MEASURED, ROUNDS, FIRSTS = 30, 100, 3, 5

# name: (site, path, the script a web server would run for it)
PAGES = {
    "wp-front": ("wp", "/site/", "/site/index.php"),
    "wp-post": ("wp", "/site/?p=1", "/site/index.php"),
    "wp-search": ("wp", "/site/?s=hello", "/site/index.php"),
    "laravel-plain": ("laravel", "/plain", "/index.php"),
    "laravel-posts": ("laravel", "/posts", "/index.php"),
    "laravel-json": ("laravel", "/api/posts", "/index.php"),
}
# Not a page of an application: a file p8 serves without running PHP (what of a request is HTTP; PHP-FPM serves no files, so
# p8 only).
EXTRA = {
    "static": ("laravel", "/robots.txt", None),
}
ALL = {**PAGES, **EXTRA}
SITES = {
    "wp": {"root": "wp", "project": "wp", "db": "wp/site/wp-content/database/.ht.sqlite", "start": "wp.start",
           "headers": {"X-P8-Origin": "http://" + HOST}},
    "laravel": {"root": "laravel/public", "project": "laravel", "db": "laravel/database/database.sqlite",
                "start": "laravel.start", "headers": {}},
}


def reset(folder, site):
    db = os.path.join(folder, SITES[site]["db"])
    for tail in ("-wal", "-shm", "-journal"):
        if os.path.exists(db + tail):
            os.unlink(db + tail)
    shutil.copyfile(os.path.join(folder, SITES[site]["start"]), db)


def headers_of(site):
    return {"Host": HOST, "User-Agent": "pages", "Accept": "text/html,application/json", **SITES[site]["headers"]}


def split_head(raw):
    head, _, body = raw.partition(b"\r\n\r\n")
    lines = head.decode("latin-1").split("\r\n")
    return lines, body


def dechunk(body):
    out = b""
    while body:
        size, _, body = body.partition(b"\r\n")
        n = int(size.split(b";")[0], 16)
        if n == 0:
            break
        out, body = out + body[:n], body[n + 2:]
    return out


class Fpm:
    """PHP-FPM with one child, spoken to in FastCGI as a web server would."""

    def __init__(self, engine, folder, site, core):
        self.root = os.path.join(folder, SITES[site]["root"])
        self.dir = tempfile.mkdtemp(prefix="fpm-", dir=os.path.join(folder, "tmp"))
        self.sock = os.path.join(self.dir, "s")
        conf = os.path.join(self.dir, "fpm.conf")
        with open(conf, "w") as f:
            f.write(f"[global]\nerror_log={self.dir}/log\ndaemonize=no\n[www]\nlisten={self.sock}\npm=static\n"
                    "pm.max_children=1\npm.max_requests=0\nclear_env=no\n")
        args = [engine["bin"], "-n", "-y", conf, "-F"]
        for k, v in engine.get("ini", {}).items():
            args += ["-d", f"{k}={v}"]
        self.proc = subprocess.Popen(["taskset", "-c", str(core)] + engine.get("wrap", []) + args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.pid = None
        for _ in range(4000 if "wrap" in engine else 200):
            time.sleep(0.05)
            kids = subprocess.run(["pgrep", "-P", str(self.proc.pid)], capture_output=True, text=True).stdout.split()
            if kids and os.path.exists(self.sock):
                self.pid = int(kids[0])
                break
        if not self.pid:
            raise SystemExit("php-fpm did not start: " + open(os.path.join(self.dir, "log")).read())

    def get(self, site, path, script):
        uri, _, query = path.partition("?")
        params = {
            "GATEWAY_INTERFACE": "CGI/1.1", "SERVER_PROTOCOL": "HTTP/1.1", "REQUEST_METHOD": "GET",
            "SCRIPT_FILENAME": self.root + script, "SCRIPT_NAME": script, "DOCUMENT_ROOT": self.root, "DOCUMENT_URI": script,
            "REQUEST_URI": path, "QUERY_STRING": query, "REMOTE_ADDR": "127.0.0.1", "REMOTE_PORT": "40000",
            # As p8's server says them (the address it listens on): WordPress prints a link less when SERVER_NAME is the
            # site's own name, and takes other branches for some servers.
            "SERVER_ADDR": "127.0.0.1", "SERVER_PORT": "80", "SERVER_NAME": "127.0.0.1", "REDIRECT_STATUS": "200",
        }
        params["SERVER_SOFTWARE"] = "PHP/8.6.1 (Development Server)"
        for k, v in headers_of(site).items():
            params["HTTP_" + k.upper().replace("-", "_")] = v
        body = b""
        for k, v in params.items():
            k, v = k.encode(), v.encode()
            for n in (len(k), len(v)):
                body += struct.pack("!B", n) if n < 128 else struct.pack("!I", n | 0x80000000)
            body += k + v
        rec = lambda kind, data: struct.pack("!BBHHBB", 1, kind, 1, len(data), 0, 0) + data
        message = rec(1, struct.pack("!HB5x", 1, 0)) + rec(4, body) + rec(4, b"") + rec(5, b"")
        started = time.perf_counter()
        s = socket.socket(socket.AF_UNIX)
        s.connect(self.sock)
        s.sendall(message)
        raw = b"".join(iter(lambda: s.recv(1 << 20), b""))
        took = time.perf_counter() - started
        s.close()
        out, i = b"", 0
        while i < len(raw):
            _, kind, _, n, pad = struct.unpack("!BBHHB", raw[i:i + 7])
            if kind == 6:
                out += raw[i + 8:i + 8 + n]
            i += 8 + n + pad
        lines, text = split_head(out)
        status = 200
        heads = []
        for line in lines:
            name, _, value = line.partition(":")
            if name.lower() == "status":
                status = int(value.split()[0])
            else:
                heads.append((name.lower(), value.strip()))
        return status, heads, text, took

    def stop(self):
        self.proc.send_signal(signal.SIGTERM)
        self.proc.wait(20)


class P8:
    """`p8 serve --workers 1`, or a native executable that serves, spoken to in HTTP/1.1."""

    def __init__(self, engine, folder, site, core):
        root = os.path.join(folder, SITES[site]["root"])
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            self.port = s.getsockname()[1]
        binary = engine["bin"].replace("{site}", site)
        args = [binary, "serve", root, "--listen", f"127.0.0.1:{self.port}", "--workers", "1"]
        for k, v in engine.get("ini", {}).items():
            args += ["-d", f"{k}={v}"]
        self.log = open(os.path.join(folder, "tmp", f"{engine['name']}-{site}.log"), "w")
        self.proc = subprocess.Popen(["taskset", "-c", str(core)] + engine.get("wrap", []) + args, stdout=subprocess.DEVNULL, stderr=self.log)
        self.pid = self.proc.pid  # taskset execs p8
        for _ in range(4000 if "wrap" in engine else 400):
            time.sleep(0.05)
            try:
                socket.create_connection(("127.0.0.1", self.port), 1).close()
                return
            except OSError:
                if self.proc.poll() is not None:
                    break
        raise SystemExit(f"{engine['name']} did not start, see {self.log.name}")

    def get(self, site, path, script):
        lines = [f"GET {path} HTTP/1.1"] + [f"{k}: {v}" for k, v in headers_of(site).items()] + ["Connection: close"]
        message = ("\r\n".join(lines) + "\r\n\r\n").encode()
        started = time.perf_counter()
        s = socket.create_connection(("127.0.0.1", self.port))
        s.sendall(message)
        raw = b"".join(iter(lambda: s.recv(1 << 20), b""))
        took = time.perf_counter() - started
        s.close()
        lines, text = split_head(raw)
        status = int(lines[0].split()[1])
        heads = [(n.lower(), v.strip()) for n, _, v in (line.partition(":") for line in lines[1:])]
        if ("transfer-encoding", "chunked") in heads:
            text = dechunk(text)
        return status, heads, text, took

    def stop(self):
        self.proc.send_signal(signal.SIGTERM)
        self.proc.wait(20)
        self.log.close()


KINDS = {"fpm": Fpm, "p8": P8}
# What the server adds, not the application.
SERVERS_OWN = {"date", "connection", "host", "transfer-encoding", "content-length", "server"}


def answer(status, heads, body):
    """The answer with clocks and random tokens taken out: a cookie's encrypted value and its expiry time."""
    kept = []
    for name, value in heads:
        if name in SERVERS_OWN:
            continue
        if name == "set-cookie":
            value = re.sub(r"^([^=]+)=[^;]*", r"\1=*", value)
            value = re.sub(r"(?i)expires=[^;]*", "expires=*", value)
            value = re.sub(r"Max-Age=71[89]\d(?!\d)", "Max-Age=7200", value)  # "expires" less now: seconds may pass between
        if name == "x-powered-by":
            value = re.sub(r" p8/\S+$", "", value)  # p8 adds its own name to PHP's
        kept.append(f"{name}: {value}")
    return status, sorted(kept), body


def rows(folder, site):
    """The database's rows after a run, without what is random or a clock in Laravel's sessions."""
    db = sqlite3.connect(f"file:{os.path.join(folder, SITES[site]['db'])}?mode=ro", uri=True)
    db.text_factory = bytes
    out = {}
    for (table,) in db.execute("select name from sqlite_master where type='table' order by name").fetchall():
        name = table.decode()
        cols = [c[1].decode() for c in db.execute(f'pragma table_info("{name}")')]
        if name == "sessions":
            cols = [c for c in cols if c not in ("id", "payload", "last_activity")]
        found = db.execute("select " + ", ".join(f'"{c}"' for c in cols) + f' from "{name}"').fetchall()
        # A time in seconds (2025 to 2033) is a clock, wherever it is.
        out[name] = sorted(re.sub(r"(?<!\d)1[78]\d{8}(?!\d)", "*", repr(row)) for row in found)
    db.close()
    return out


class Perf:
    """perf stat on a running process, counting only between start() and stop()."""

    def __init__(self, pid, folder):
        self.dir = tempfile.mkdtemp(prefix="perf-", dir=os.path.join(folder, "tmp"))
        ctl, ack = os.path.join(self.dir, "ctl"), os.path.join(self.dir, "ack")
        os.mkfifo(ctl), os.mkfifo(ack)
        self.out = os.path.join(self.dir, "out")
        self.proc = subprocess.Popen(["taskset", "-c", "0", "perf", "stat", "-x", ",", "-o", self.out, "-e", ",".join(EVENTS), "-p", str(pid),
                                      "-D", "-1", "--control", f"fifo:{ctl},{ack}"], stdout=subprocess.DEVNULL)
        self.ctl, self.ack = open(ctl, "w"), open(ack, "r")

    def tell(self, word):
        self.ctl.write(word + "\n")
        self.ctl.flush()
        self.ack.readline()

    def start(self):
        self.tell("enable")

    def stop(self):
        self.tell("disable")
        self.proc.send_signal(signal.SIGINT)
        self.proc.wait(20)
        found = {}
        for line in open(self.out):
            part = line.strip().split(",")
            if len(part) > 2 and part[2] in EVENTS:
                found[part[2]] = float(part[0])
        missing = [e for e in EVENTS if e not in found]
        if missing:
            raise SystemExit(f"perf did not count {missing}")
        return found


def difference(want, got):
    """Why two answers differ, in a line; none when they are the same."""
    if want[0] != got[0]:
        return f"status {got[0]}, PHP {want[0]}"
    if want[1] != got[1]:
        return "headers: only PHP " + str([h for h in want[1] if h not in got[1]]) + ", only here " + str([h for h in got[1] if h not in want[1]])
    if want[2] != got[2]:
        at = next((i for i, (a, b) in enumerate(zip(want[2], got[2])) if a != b), min(len(want[2]), len(got[2])))
        return f"body: {len(got[2])} bytes, PHP {len(want[2])}, first difference at {at}: PHP {want[2][at - 30:at + 50]!r}, here {got[2][at - 30:at + 50]!r}"
    return None


def quiet():
    """Wait (at most 20 minutes) while a CI job runs on this machine: a measurement beside one is not kept."""
    for _ in range(1200):
        if subprocess.run(["pgrep", "-x", "Runner.Worker"], capture_output=True).returncode:
            return
        time.sleep(1)
    raise SystemExit("a CI job has been running here for 20 minutes")


def batch(engine, config, page, warmup, measured, counted=True):
    """A fresh process and database, `warmup` requests, then `measured` ones counted. Every answer is kept. One that a CI
    job ran beside (it started meanwhile) is taken again."""
    while True:
        quiet()
        taken = one_batch(engine, config, page, warmup, measured, counted)
        if subprocess.run(["pgrep", "-x", "Runner.Worker"], capture_output=True).returncode:
            return taken
        print(f"{page} {engine['name']}: a CI job started, taken again", file=sys.stderr, flush=True)


def one_batch(engine, config, page, warmup, measured, counted):
    site, path, script = ALL[page]
    reset(config["folder"], site)
    server = KINDS[engine["kind"]](engine, config["folder"], site, config["core"])
    try:
        answers = [server.get(site, path, script) for _ in range(warmup)]
        perf = Perf(server.pid, config["folder"]) if counted else None
        if perf:
            perf.start()
        timed = [server.get(site, path, script) for _ in range(measured)]
        counts = perf.stop() if perf else {}
    finally:
        server.stop()
    seen = [answer(*a[:3]) for a in answers + timed]
    return {"answers": seen, "counts": {k: v / measured for k, v in counts.items()}, "wall": [a[3] for a in timed],
            "rows": rows(config["folder"], site)}


def same(want, run):
    """Every answer of the run is PHP's, and so are the rows it left; else why not."""
    for i, got in enumerate(run["answers"]):
        why = difference(want["answers"][min(i, len(want["answers"]) - 1)], got)
        if why:
            return f"request {i + 1}: {why}"
    for table in sorted(set(want["rows"]) | set(run["rows"])):
        a, b = want["rows"].get(table, []), run["rows"].get(table, [])
        if a != b:
            return f"table {table}: only PHP {[r for r in a if r not in b][:2]}, only here {[r for r in b if r not in a][:2]} ({len(a)} and {len(b)} rows)"
    return None


def check(config):
    bad = 0
    for page in PAGES:
        want = None
        for engine in config["engines"]:
            run = batch(engine, config, page, 3, 1, counted=False)
            want = want or run
            why = same(want, run)
            status, _, body = run["answers"][-1]
            print(f"{page:14} {engine['name']:8} {status} {len(body):6} bytes {hashlib.sha256(body).hexdigest()[:12]}  {why or 'same'}", flush=True)
            bad += bool(why)
    return bad


def settle(config):
    """Run each site's pages once on PHP and start every run from there: a site's very first request does work of its own
    (WordPress schedules its jobs), which no later one does."""
    for site in SITES:
        reset(config["folder"], site)
        engine = config["engines"][0]
        server = KINDS[engine["kind"]](engine, config["folder"], site, config["core"])
        try:
            for name, (where, path, script) in PAGES.items():
                if where == site:
                    status = [server.get(site, path, script)[0] for _ in range(2)]
                    print(name, status, flush=True)
        finally:
            server.stop()
        source = sqlite3.connect(os.path.join(config["folder"], SITES[site]["db"]))
        if site == "laravel":
            source.execute("delete from sessions")
            source.commit()
        source.execute("pragma wal_checkpoint(truncate)")
        source.close()
        shutil.copyfile(os.path.join(config["folder"], SITES[site]["db"]), os.path.join(config["folder"], SITES[site]["start"]))


def spread(values):
    return {"median": statistics.median(values), "min": min(values), "max": max(values)}


def run(config, pages):
    results = []
    for page in pages:
        want, first, warm, wrong = {}, {}, {}, {}
        engines = [e for e in config["engines"] if ALL[page][2] or e["kind"] != "fpm"]
        for r in range(max(FIRSTS, ROUNDS)):
            # The engines take turns going first.
            order = engines[r % len(engines):] + engines[:r % len(engines)]
            for kind, warmup, measured, times in (("first", 0, 1, FIRSTS), ("warm", WARMUP, MEASURED, ROUNDS)):
                if r >= times:
                    continue
                if kind not in want:
                    want[kind] = batch(engines[0], config, page, warmup, measured, counted=False)
                for engine in order:
                    got = batch(engine, config, page, warmup, measured)
                    why = same(want[kind], got)
                    if why:
                        wrong[engine["name"]] = f"{kind}: {why}"
                    (first if kind == "first" else warm).setdefault(engine["name"], []).append(got)
        for engine in engines:
            name = engine["name"]
            row = {"page": page, "engine": name}
            if name in wrong:
                row["wrong"] = wrong[name]
            else:
                for kind, runs in (("first", first[name]), ("warm", warm[name])):
                    row[kind] = {e: spread([x["counts"][e] for x in runs]) for e in EVENTS}
                    row[kind]["wall ms"] = spread([1000 * statistics.median(x["wall"]) for x in runs])
            results.append(row)
            print(json.dumps(row), flush=True)
    with open(config["out"], "w") as f:
        json.dump(results, f, indent=1)


def table(path):
    """The runs' rows (as `run` prints them) as Markdown: the median, the lowest and highest round, and beside the first
    engine how many times it; "same" when the two engines' ranges overlap."""
    shown = [("CPU ms", "task-clock:u", 1), ("million cycles", "cycles:u", 1e-6), ("million instructions", "instructions:u", 1e-6),
             ("thousand branch misses", "branch-misses:u", 1e-3), ("page faults", "page-faults:u", 1), ("response ms", "wall ms", 1)]
    found = [json.loads(line) for line in open(path)]
    for kind, title in (("warm", f"Warm: per request, {ROUNDS} rounds of {MEASURED} after {WARMUP} discarded"), ("first", f"First request of a fresh process, {FIRSTS} times")):
        print(f"\n**{title}**\n\n| page | engine | " + " | ".join(n for n, _, _ in shown) + " |\n|---|---|" + "---|" * len(shown))
        for row in found:
            if "wrong" in row:
                print(f"| {row['page']} | {row['engine']} | no number: {row['wrong'][:120]} |" + " |" * (len(shown) - 1))
                continue
            base = next(r for r in found if r["page"] == row["page"])
            cells = []
            for _, event, scale in shown:
                a = row[kind][event]
                cell = f"{a['median'] * scale:.2f} ({a['min'] * scale:.2f} to {a['max'] * scale:.2f})"
                if row is not base and "wrong" not in base:
                    b = base[kind][event]
                    overlap = a["min"] <= b["max"] and b["min"] <= a["max"]
                    cell += ", same" if overlap else f", {a['median'] / b['median']:.2f}x" if b["median"] else ""
                cells.append(cell)
            print(f"| {row['page']} | {row['engine']} | " + " | ".join(cells) + " |")


if __name__ == "__main__":
    if sys.argv[1] == "table":
        sys.exit(table(sys.argv[2]))
    with open(sys.argv[1]) as f:
        config = json.load(f)
    os.makedirs(os.path.join(config["folder"], "tmp"), exist_ok=True)
    if sys.argv[2] == "settle":
        settle(config)
    elif sys.argv[2] == "check":
        sys.exit(1 if check(config) else 0)
    elif sys.argv[2] == "run":
        run(config, sys.argv[3:] or list(PAGES))
